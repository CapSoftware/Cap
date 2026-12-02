//! Applying a canvas edit: write the sidecar, reload the source off the UI
//! thread, carry every annotation to the same pixels, restart the renderer.

use cap_project::{Annotation, AnnotationType};
use gpui::{Context, Window};

use super::model::{Affine, CanvasEdit};
use crate::screenshot_annotations as annotations;
use crate::screenshot_editor::ScreenshotEditorWindow;

/// Move `annotations` through `map` (source pixels to source pixels).
/// Positions map corner by corner; arrows keep their direction, boxes are
/// normalised, and freehand points are re-expressed against the new box.
pub fn remap_annotations(list: &mut [Annotation], map: &Affine) {
    for annotation in list {
        let start = map.apply((annotation.x, annotation.y));
        let end = map.apply((
            annotation.x + annotation.width,
            annotation.y + annotation.height,
        ));
        let absolute_points: Option<Vec<(f64, f64)>> = annotation.points.as_ref().map(|points| {
            let width = if annotation.width == 0. { 1. } else { annotation.width };
            let height = if annotation.height == 0. { 1. } else { annotation.height };
            points
                .iter()
                .map(|p| map.apply((annotation.x + p[0] * width, annotation.y + p[1] * height)))
                .collect()
        });

        match annotation.annotation_type {
            AnnotationType::Arrow => {
                annotation.x = start.0;
                annotation.y = start.1;
                annotation.width = end.0 - start.0;
                annotation.height = end.1 - start.1;
            }
            _ => {
                annotation.x = start.0.min(end.0);
                annotation.y = start.1.min(end.1);
                annotation.width = (end.0 - start.0).abs();
                annotation.height = (end.1 - start.1).abs();
            }
        }

        if let Some(points) = absolute_points {
            let width = if annotation.width == 0. { 1. } else { annotation.width };
            let height = if annotation.height == 0. { 1. } else { annotation.height };
            annotation.points = Some(
                points
                    .into_iter()
                    .map(|(x, y)| [(x - annotation.x) / width, (y - annotation.y) / height])
                    .collect(),
            );
        }
    }
}

/// From the preview frame's pixels to the source's (or back): the content
/// rect in the frame covers the cropped source.
fn frame_to_source(transform: &annotations::ImageTransform, source: (f64, f64)) -> Affine {
    let sx = source.0 / transform.size.0.max(f64::EPSILON);
    let sy = source.1 / transform.size.1.max(f64::EPSILON);
    Affine::scale(sx, sy).after(&Affine::translate(-transform.offset.0, -transform.offset.1))
}

impl ScreenshotEditorWindow {
    /// Make `next` the bundle's canvas edit. Annotations follow their pixels.
    /// A crop the project carries from before Crop & Resize existed is
    /// cleared; with `fold_legacy_crop` it first becomes the edit's crop, so
    /// tools other than Crop & Resize keep it.
    pub(crate) fn apply_canvas_edit(
        &mut self,
        mut next: CanvasEdit,
        fold_legacy_crop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.reloading {
            return;
        }
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        let clear_project_crop = self.project.background.crop.is_some();
        if fold_legacy_crop
            && next.crop.is_none()
            && let Some(crop) = self.project.background.crop.as_ref()
            && info.edit.crop.is_none()
            && info.edit.resize.is_none()
            && !info.edit.auto_balance
            && info.inset == 0
        {
            next.crop = Some(super::model::IRect::new(
                i64::from(crop.position.x),
                i64::from(crop.position.y),
                crop.size.x,
                crop.size.y,
            ));
        }
        if next == info.edit
            && !clear_project_crop
            && info.inset == self.project.background.inset.min(super::background::MAX_INSET)
        {
            return;
        }
        self.canvas.reloading = true;
        cx.notify();

        let bundle = self.bundle.clone();
        let save_edit = next.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    save_edit
                        .save(&bundle)
                        .map_err(|error| format!("Could not save the canvas edit: {error}"))?;
                    let source = crate::screenshot_editor::load_source(&bundle)?;
                    let info = super::canvas_info(&bundle)
                        .ok_or_else(|| "The canvas edit did not load".to_string())?;
                    Ok::<_, String>((source, info))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.canvas.reloading = false;
                match loaded {
                    Ok((source, new_info)) => {
                        this.canvas_source_reloaded(source, info, new_info, clear_project_crop, window, cx)
                    }
                    Err(error) => {
                        tracing::error!("applying the canvas edit failed: {error}");
                        // Put the old edit back on disk so the next open
                        // matches what is on screen.
                        let _ = info.edit.save(&this.bundle);
                        this.toast_error(error, window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.canvas.reload_task = Some(task);
    }

    /// The new source is decoded: move the annotations across, record one
    /// history entry, and hand the renderer the new pixels.
    fn canvas_source_reloaded(
        &mut self,
        source: crate::screenshot_editor::LoadedSource,
        old: super::CanvasInfo,
        new: super::CanvasInfo,
        clear_project_crop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let image_size = (source.width, source.height);
        // Aligned content sits off-centre; take that offset out first, the
        // alignment is put back on the new frame.
        if let Some(position) = self.project.background.display_position.take() {
            let delta = (
                (position.x.clamp(0., 1.) - 0.5) * f64::from(self.frame_size.0),
                (position.y.clamp(0., 1.) - 0.5) * f64::from(self.frame_size.1),
            );
            for annotation in &mut self.project.annotations {
                annotation.x -= delta.0;
                annotation.y -= delta.1;
            }
        }
        self.canvas.panel.align_state = None;
        if let Some(old_size) = self.image_size {
            let old_size = (old_size.0 as f64, old_size.1 as f64);
            let crop = self.project.background.crop.clone();
            let crop_origin = crop
                .as_ref()
                .map_or((0., 0.), |crop| (f64::from(crop.position.x), f64::from(crop.position.y)));
            let crop_size = crop
                .as_ref()
                .map_or(old_size, |crop| (f64::from(crop.size.x), f64::from(crop.size.y)));
            let frame_transform = annotations::calculate_image_transform(
                (f64::from(self.frame_size.0), f64::from(self.frame_size.1)),
                old_size,
                self.project.background.padding,
                crop.as_ref(),
                self.project.aspect_ratio.as_ref(),
            );
            // frame -> cropped old source -> full old source -> original.
            let to_old_source = Affine::translate(crop_origin.0, crop_origin.1)
                .after(&frame_to_source(&frame_transform, crop_size));
            if let Some(from_old) = old.transform.inverse() {
                let to_new = new.transform.after(&from_old).after(&to_old_source);
                remap_annotations(&mut self.project.annotations, &to_new);
            }
        }
        if clear_project_crop {
            self.project.background.crop = None;
        }
        // The annotations are in new source pixels now; the first frame from
        // the new renderer carries them into frame space.
        self.previous_transform = Some((
            (-10., -10.),
            annotations::ImageTransform {
                offset: (0., 0.),
                size: (f64::from(image_size.0), f64::from(image_size.1)),
            },
        ));
        self.history.record(&self.project);
        self.canvas.info = Some(new);
        let Some(handle) = window.window_handle().downcast::<ScreenshotEditorWindow>() else {
            return;
        };
        cx.spawn(async move |_, cx| {
            crate::screenshot_editor::run_renderer(source, handle, true, cx).await;
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotation(kind: AnnotationType, x: f64, y: f64, w: f64, h: f64) -> Annotation {
        Annotation {
            id: "a".into(),
            annotation_type: kind,
            x,
            y,
            width: w,
            height: h,
            stroke_color: "#F00".into(),
            stroke_width: 4.,
            fill_color: "transparent".into(),
            opacity: 1.,
            rotation: 0.,
            text: None,
            mask_type: None,
            mask_level: None,
            points: None,
        }
    }

    #[test]
    fn a_translation_moves_every_annotation_by_the_same_amount() {
        let mut list = vec![annotation(AnnotationType::Rectangle, 10., 20., 30., 40.)];
        remap_annotations(&mut list, &Affine::translate(100., 50.));
        let a = &list[0];
        assert_eq!((a.x, a.y, a.width, a.height), (110., 70., 30., 40.));
    }

    #[test]
    fn a_quarter_turn_turns_boxes_and_keeps_arrows_pointing_the_same_way() {
        // 90 degrees clockwise on a 100 x 50 canvas: (x, y) -> (50 - y, x).
        let turn = super::super::model::orient_affine((100, 50), 1, false, false);
        let mut list = vec![
            annotation(AnnotationType::Rectangle, 10., 5., 20., 10.),
            annotation(AnnotationType::Arrow, 0., 0., 10., 0.),
        ];
        remap_annotations(&mut list, &turn);
        let rect = &list[0];
        assert_eq!((rect.x, rect.y, rect.width, rect.height), (35., 10., 10., 20.));
        let arrow = &list[1];
        // A rightward arrow at the top-left now points down at the top-right.
        assert_eq!((arrow.x, arrow.y, arrow.width, arrow.height), (50., 0., 0., 10.));
    }

    #[test]
    fn freehand_points_follow_a_flip() {
        let flip = super::super::model::orient_affine((100, 100), 0, true, false);
        let mut draw = annotation(AnnotationType::Draw, 10., 10., 20., 20.);
        draw.points = Some(vec![[0., 0.], [1., 1.]]);
        let mut list = vec![draw];
        remap_annotations(&mut list, &flip);
        let a = &list[0];
        assert_eq!((a.x, a.y, a.width, a.height), (70., 10., 20., 20.));
        // The stroke went down-right; mirrored it goes down-left.
        assert_eq!(a.points.as_ref().unwrap(), &vec![[1., 0.], [0., 1.]]);
    }

    #[test]
    fn frame_space_maps_through_the_content_rect() {
        let transform = annotations::ImageTransform {
            offset: (20., 10.),
            size: (300., 150.),
        };
        let map = frame_to_source(&transform, (600., 300.));
        assert_eq!(map.apply((20., 10.)), (0., 0.));
        assert_eq!(map.apply((320., 160.)), (600., 300.));
    }
}
