
use std::hash::{Hash, Hasher};

use cap_project::{Annotation, AnnotationType};
use gpui::{Context, Window};

use super::model::{Affine, IRect};
use crate::screenshot_annotations as annotations;
use crate::screenshot_editor::ScreenshotEditorWindow;

/// A cheap fingerprint of the annotation list, so the check runs once per
/// change rather than every frame.
pub fn signature(list: &[Annotation]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    list.len().hash(&mut hasher);
    for annotation in list {
        for value in [annotation.x, annotation.y, annotation.width, annotation.height] {
            value.to_bits().hash(&mut hasher);
        }
    }
    hasher.finish()
}

pub fn annotations_bounds(list: &[Annotation]) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for annotation in list {
        let pad = match annotation.annotation_type {
            AnnotationType::Arrow => annotation.stroke_width * 3.,
            AnnotationType::Text => 0.,
            _ => annotation.stroke_width / 2.,
        };
        let x0 = annotation.x.min(annotation.x + annotation.width) - pad;
        let y0 = annotation.y.min(annotation.y + annotation.height) - pad;
        let x1 = annotation.x.max(annotation.x + annotation.width) + pad;
        let y1 = annotation.y.max(annotation.y + annotation.height) + pad;
        bounds = Some(match bounds {
            None => (x0, y0, x1, y1),
            Some((a, b, c, d)) => (a.min(x0), b.min(y0), c.max(x1), d.max(y1)),
        });
    }
    bounds
}

pub fn overflow(content: (f64, f64, f64, f64), bounds: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    (
        (content.0 - bounds.0).max(0.),
        (content.1 - bounds.1).max(0.),
        (bounds.2 - content.2).max(0.),
        (bounds.3 - content.3).max(0.),
    )
}

/// Canvas pixels per composed pixel: 1 unless the canvas was scaled down to
/// fit the renderer's texture limit. Quarter turns and flips keep it at 1.
pub fn canvas_scale(transform: &Affine) -> f64 {
    let scale = transform.a.hypot(transform.b);
    if scale > 0. { scale } else { 1. }
}

pub fn grown(rect: IRect, by: (u32, u32, u32, u32)) -> IRect {
    IRect::new(
        rect.x - i64::from(by.0),
        rect.y - i64::from(by.1),
        rect.width + by.0 + by.2,
        rect.height + by.1 + by.3,
    )
}

impl ScreenshotEditorWindow {
    pub(crate) fn auto_expand_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.canvas.settings.auto_expand_canvas
            || self.annotation_state.gesture_active()
            || self.project.annotations.is_empty()
        {
            return;
        }
        let signature = signature(&self.project.annotations);
        if self.canvas.expand_checked == Some(signature) {
            return;
        }
        self.canvas.expand_checked = Some(signature);
        let (Some(info), Some(image_size)) = (self.canvas.info.clone(), self.image_size) else {
            return;
        };
        if info.edit.resize.is_some() || info.edit.auto_balance || info.inset != 0 {
            return;
        }
        let Some(bounds) = annotations_bounds(&self.project.annotations) else {
            return;
        };
        let rect = annotations::image_rect(
            (f64::from(self.frame_size.0), f64::from(self.frame_size.1)),
            Some((f64::from(image_size.0), f64::from(image_size.1))),
            annotations::Padding::of(&self.project.background),
            self.project.background.crop.as_ref(),
            self.project.aspect_ratio.as_ref(),
        );
        let content = (rect.x, rect.y, rect.x + rect.width, rect.y + rect.height);
        let over = overflow(content, bounds);
        if over.0 < 1. && over.1 < 1. && over.2 < 1. && over.3 < 1. {
            return;
        }
        let crop_width = self
            .project
            .background
            .crop
            .as_ref()
            .map_or(f64::from(image_size.0), |crop| f64::from(crop.size.x));
        // Growth is measured in canvas pixels and applied to the composed
        // image, which a canvas past the texture limit shows scaled down.
        let scale = crop_width / rect.width.max(1.) / canvas_scale(&info.transform);
        let to_source = |value: f64| (value * scale).ceil() as u32;
        let by = (to_source(over.0), to_source(over.1), to_source(over.2), to_source(over.3));

        let oriented = super::model::turned_size(
            {
                let placed: Vec<((u32, u32), i64, i64)> = info
                    .edit
                    .layers
                    .iter()
                    .zip(&info.layer_sizes)
                    .map(|(layer, size)| (*size, layer.x, layer.y))
                    .collect();
                let bounds = super::model::composed_bounds(info.original, &placed);
                (bounds.width, bounds.height)
            },
            info.edit.quarter_turns,
        );
        let base = info
            .edit
            .crop
            .or_else(|| {
                self.project.background.crop.as_ref().map(|crop| {
                    IRect::new(
                        i64::from(crop.position.x),
                        i64::from(crop.position.y),
                        crop.size.x,
                        crop.size.y,
                    )
                })
            })
            .unwrap_or_else(|| IRect::of_size(oriented));
        let next_crop = grown(base, by);
        if next_crop.width > super::model::MAX_CANVAS || next_crop.height > super::model::MAX_CANVAS {
            return;
        }
        let mut next = info.edit.clone();
        next.crop = Some(next_crop);
        self.apply_canvas_edit(next, false, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_annotation(x: f64, y: f64, w: f64, h: f64) -> Annotation {
        Annotation {
            id: "r".into(),
            annotation_type: AnnotationType::Rectangle,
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
            style: None,
        }
    }

    #[test]
    fn an_annotation_past_the_right_edge_overflows_only_there() {
        let list = vec![rect_annotation(80., 10., 40., 20.)];
        let bounds = annotations_bounds(&list).unwrap();
        assert_eq!(bounds, (78., 8., 122., 32.));
        let over = overflow((0., 0., 100., 50.), bounds);
        assert_eq!(over, (0., 0., 22., 0.));
        assert_eq!(grown(IRect::of_size((100, 50)), (0, 0, 22, 0)), IRect::new(0, 0, 122, 50));
    }

    #[test]
    fn a_drawn_backwards_box_still_counts_and_inside_means_no_overflow() {
        let list = vec![rect_annotation(50., 40., -20., -20.)];
        let bounds = annotations_bounds(&list).unwrap();
        assert_eq!(overflow((0., 0., 100., 100.), bounds), (0., 0., 0., 0.));
    }

    #[test]
    fn growth_on_a_fitted_canvas_is_measured_in_composed_pixels() {
        assert_eq!(canvas_scale(&Affine::IDENTITY), 1.);
        let turned = Affine {
            a: 0.,
            b: 1.,
            c: -1.,
            d: 0.,
            tx: 10.,
            ty: 0.,
        };
        assert_eq!(canvas_scale(&turned), 1.);
        let fitted = super::super::model::fit_within(
            super::super::model::CanvasOutput {
                image: image::RgbaImage::new(100, 11024),
                transform: Affine::translate(-5., 0.),
            },
            8192,
        );
        let scale = canvas_scale(&fitted.transform);
        assert!((scale - 74. / 100.).abs() < 1e-9, "{scale}");
    }

    #[test]
    fn the_signature_changes_with_the_list() {
        let a = vec![rect_annotation(1., 2., 3., 4.)];
        let b = vec![rect_annotation(1., 2., 3., 5.)];
        assert_ne!(signature(&a), signature(&b));
        assert_eq!(signature(&a), signature(&a.clone()));
    }
}
