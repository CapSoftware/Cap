
use cap_project::{Annotation, AnnotationType, ProjectConfiguration, XY};
use cap_rendering::{ProjectUniforms, RenderOptions};
use gpui::{Context, Window};

use super::model::{Affine, CanvasEdit};
use crate::screenshot_annotations as annotations;
use crate::screenshot_editor::ScreenshotEditorWindow;

pub fn remap_annotations(list: &mut [Annotation], map: &Affine) {
    remap_annotations_within(list, map, None);
}

/// `image` is the image's rect in the target frame, as (origin, size): text
/// that sat on the image stays on it after a quarter turn.
pub fn remap_annotations_within(
    list: &mut [Annotation],
    map: &Affine,
    image: Option<((f64, f64), (f64, f64))>,
) {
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
            // Text stays upright and its height is the font size, so a quarter
            // turn moves the box without swapping its sides. Each side takes
            // the target frame's scale along it, as a turn and then a resize
            // applied one after the other would.
            AnnotationType::Text if map.b.abs() > map.a.abs() => {
                let mapped = (
                    start.0.min(end.0),
                    start.1.min(end.1),
                    start.0.max(end.0),
                    start.1.max(end.1),
                );
                let center = map.apply((
                    annotation.x + annotation.width / 2.,
                    annotation.y + annotation.height / 2.,
                ));
                annotation.width *= map.a.hypot(map.c);
                annotation.height *= map.b.hypot(map.d);
                annotation.x = center.0 - annotation.width / 2.;
                annotation.y = center.1 - annotation.height / 2.;
                if let Some(((left, top), (width, height))) = image
                    && mapped.0 >= left
                    && mapped.1 >= top
                    && mapped.2 <= left + width
                    && mapped.3 <= top + height
                {
                    let right = (left + width - annotation.width).max(left);
                    let bottom = (top + height - annotation.height).max(top);
                    annotation.x = annotation.x.clamp(left, right);
                    annotation.y = annotation.y.clamp(top, bottom);
                }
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

/// A canvas edit puts an off-centre image back in the middle of its frame,
/// and its annotations move with it.
pub fn drop_display_position(project: &mut ProjectConfiguration, frame_size: (f32, f32)) {
    if let Some(position) = project.background.display_position.take() {
        let delta = (
            (position.x.clamp(0., 1.) - 0.5) * f64::from(frame_size.0),
            (position.y.clamp(0., 1.) - 0.5) * f64::from(frame_size.1),
        );
        for annotation in &mut project.annotations {
            annotation.x -= delta.0;
            annotation.y -= delta.1;
        }
    }
}

/// From the frame `project`'s annotations are drawn in (an `old_size` source
/// laid out at `frame_size`) back to the pixels of the capture, through the
/// canvas edit `old` made that source with.
pub fn frame_to_original(
    project: &ProjectConfiguration,
    old_size: (u32, u32),
    frame_size: (f32, f32),
    old: &super::CanvasInfo,
) -> Option<Affine> {
    let old_size = (f64::from(old_size.0), f64::from(old_size.1));
    let crop = project.background.crop.clone();
    let crop_origin = crop.as_ref().map_or((0., 0.), |crop| {
        (f64::from(crop.position.x), f64::from(crop.position.y))
    });
    let crop_size = crop.as_ref().map_or(old_size, |crop| {
        (f64::from(crop.size.x), f64::from(crop.size.y))
    });
    let frame_transform = annotations::calculate_image_transform(
        (f64::from(frame_size.0), f64::from(frame_size.1)),
        old_size,
        annotations::Padding::of(&project.background),
        crop.as_ref(),
        project.aspect_ratio.as_ref(),
    );
    let to_old_source = Affine::translate(crop_origin.0, crop_origin.1)
        .after(&frame_to_source(&frame_transform, crop_size));
    old.transform
        .inverse()
        .map(|from_old| from_old.after(&to_old_source))
}

/// Moves `project`'s annotations from the capture's pixels (see
/// [`frame_to_original`]) into the frame `transform` lays out for the
/// `image_size` source the canvas edit `new` made.
pub fn remap_onto(
    project: &mut ProjectConfiguration,
    image_size: (u32, u32),
    transform: &annotations::ImageTransform,
    new: &super::CanvasInfo,
    to_original: &Affine,
) {
    let source_to_frame =
        Affine::translate(transform.offset.0, transform.offset.1).after(&Affine::scale(
            transform.size.0 / f64::from(image_size.0.max(1)),
            transform.size.1 / f64::from(image_size.1.max(1)),
        ));
    let map = source_to_frame.after(&new.transform).after(to_original);
    remap_annotations_within(
        &mut project.annotations,
        &map,
        Some((transform.offset, transform.size)),
    );
}

fn frame_to_source(transform: &annotations::ImageTransform, source: (f64, f64)) -> Affine {
    let sx = source.0 / transform.size.0.max(f64::EPSILON);
    let sy = source.1 / transform.size.1.max(f64::EPSILON);
    Affine::scale(sx, sy).after(&Affine::translate(-transform.offset.0, -transform.offset.1))
}

/// A project snapshot's fingerprint, so undo can find the canvas edit that
/// went with it (canvas edits live outside `ProjectConfiguration`).
pub fn state_key(project: &ProjectConfiguration) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(project)
        .unwrap_or_default()
        .hash(&mut hasher);
    hasher.finish()
}

pub fn frame_layout(
    image_size: (u32, u32),
    project: &ProjectConfiguration,
) -> ((f32, f32), annotations::ImageTransform) {
    let options = RenderOptions {
        camera_size: None,
        screen_size: XY::new(image_size.0, image_size.1),
        preserve_screen_alpha: true,
    };
    let (base_w, base_h) = ProjectUniforms::get_base_size(&options, project);
    let (frame_w, frame_h) =
        ProjectUniforms::get_output_size(&options, project, XY::new(base_w, base_h));
    let transform = annotations::calculate_image_transform(
        (f64::from(frame_w), f64::from(frame_h)),
        (f64::from(image_size.0), f64::from(image_size.1)),
        annotations::Padding::of(&project.background),
        project.background.crop.as_ref(),
        project.aspect_ratio.as_ref(),
    );
    ((frame_w as f32, frame_h as f32), transform)
}

const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Debug, Default)]
pub(crate) struct CanvasHistory {
    entries: Vec<CanvasEdit>,
    cursor: usize,
    last_step: usize,
}

impl CanvasHistory {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.cursor = 0;
        self.last_step = 0;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn reset(&mut self, history_step: usize, edit: CanvasEdit) {
        self.entries.clear();
        self.entries.push(edit);
        self.cursor = 0;
        self.last_step = history_step;
    }

    pub(crate) fn sync_non_canvas(&mut self, history_step: usize) {
        let added = history_step.saturating_sub(self.last_step);
        if added == 0 || self.entries.is_empty() {
            self.last_step = history_step;
            return;
        }
        let current = self.entries[self.cursor].clone();
        self.entries.truncate(self.cursor + 1);
        for _ in 0..added {
            if self.entries.len() >= HISTORY_LIMIT {
                let excess = self.entries.len() - HISTORY_LIMIT + 1;
                self.entries.drain(0..excess);
            }
            self.entries.push(current.clone());
        }
        self.cursor = self.entries.len() - 1;
        self.last_step = history_step;
    }

    pub(crate) fn record_edit(&mut self, history_step: usize, edit: CanvasEdit) {
        if self.entries.is_empty() {
            self.reset(history_step, edit);
            return;
        }
        if history_step <= self.last_step {
            self.entries[self.cursor] = edit;
            return;
        }
        let non_canvas = history_step - self.last_step - 1;
        if non_canvas > 0 {
            self.sync_non_canvas(self.last_step + non_canvas);
        }
        self.entries.truncate(self.cursor + 1);
        if self.entries.len() >= HISTORY_LIMIT {
            let excess = self.entries.len() - HISTORY_LIMIT + 1;
            self.entries.drain(0..excess);
        }
        self.entries.push(edit);
        self.cursor = self.entries.len() - 1;
        self.last_step = history_step;
    }

    pub(crate) fn step_undo(&mut self) -> Option<&CanvasEdit> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        self.entries.get(self.cursor)
    }

    pub(crate) fn step_redo(&mut self) -> Option<&CanvasEdit> {
        if self.cursor + 1 >= self.entries.len() {
            return None;
        }
        self.cursor += 1;
        self.entries.get(self.cursor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reload {
    /// `flatten`: this reload puts a flattened image in, so it takes the
    /// annotations with it.
    Edit {
        clear_project_crop: bool,
        flatten: bool,
    },
    Restore,
}

impl ScreenshotEditorWindow {
    pub(crate) fn apply_canvas_edit(
        &mut self,
        mut next: CanvasEdit,
        fold_legacy_crop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        let clear_project_crop = self.project.background.crop.is_some();
        if fold_legacy_crop {
            self.fold_legacy_crop(&mut next, &info);
        }
        if next == info.edit && !clear_project_crop {
            return;
        }
        self.reload_canvas(
            next,
            info.inset,
            Reload::Edit {
                clear_project_crop,
                flatten: false,
            },
            window,
            cx,
        );
    }

    /// Flatten Annotations: the image and its annotations (no background)
    /// become the canvas's new base image, and the annotations go. One undo
    /// step brings them back.
    pub(crate) fn flatten_annotations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.annotations.is_empty() || self.canvas.reloading {
            return;
        }
        let (Some(export_tx), Some(info)) = (self.export_tx.clone(), self.canvas.info.clone()) else {
            return;
        };
        let mut config = self.project.clone();
        let background = &mut config.background;
        background.source = cap_project::BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0,
        };
        background.padding = 0.;
        background.rounding = 0.;
        background.shadow = 0.;
        background.advanced_shadow = None;
        background.border = None;
        background.frame = None;
        background.notch = None;
        background.display_position = None;
        config.aspect_ratio = None;
        // The annotations sit in the padded frame; move them into the
        // background-free one so they land on the same pixels.
        if let Some(image_size) = self.image_size {
            let (frame, from) = frame_layout(image_size, &self.project);
            if let Some(position) = self.project.background.display_position.as_ref() {
                let delta = (
                    (position.x.clamp(0., 1.) - 0.5) * f64::from(frame.0),
                    (position.y.clamp(0., 1.) - 0.5) * f64::from(frame.1),
                );
                for annotation in &mut config.annotations {
                    annotation.x -= delta.0;
                    annotation.y -= delta.1;
                }
            }
            let (_, to) = frame_layout(image_size, &config);
            let map = Affine::translate(to.offset.0, to.offset.1)
                .after(&Affine::scale(
                    to.size.0 / from.size.0.max(f64::EPSILON),
                    to.size.1 / from.size.1.max(f64::EPSILON),
                ))
                .after(&Affine::translate(-from.offset.0, -from.offset.1));
            remap_annotations(&mut config.annotations, &map);
        }
        let started = state_key(&self.project);
        let renderer = export_tx.clone();
        let bundle = self.bundle.clone();
        self.canvas.output.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let written = match super::output::render_output(export_tx, config, cx).await {
                Ok(image) => {
                    cx.background_executor()
                        .spawn(async move {
                            let name = next_flattened_name(&bundle);
                            super::output::write_image(
                                &image,
                                super::output::SaveFormat::Png,
                                &bundle.join(&name),
                                &super::output::file_meta(&bundle),
                            )
                                .map(|()| name)
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            this.update_in(cx, |this, window, cx| {
                this.canvas.output.busy = false;
                // Edits made while it rendered are not in the image: keep them
                // and drop this result rather than clearing them. A canvas
                // edit made meanwhile (an inset, an added image, an expand)
                // changes the source this image was drawn from, even when the
                // project reads the same: flatten again on the new source,
                // once its renderer runs.
                let edited = state_key(&this.project) != started;
                let source_changed = this
                    .canvas
                    .info
                    .as_ref()
                    .is_none_or(|now| now.edit != info.edit || now.inset != info.inset);
                let restarted = !this
                    .export_tx
                    .as_ref()
                    .is_some_and(|tx| tx.same_channel(&renderer));
                if let Ok(name) = &written
                    && (edited || this.canvas.reloading || source_changed || restarted)
                {
                    let _ = std::fs::remove_file(this.bundle.join(name));
                    if !edited {
                        if this.canvas.reloading || !restarted {
                            this.canvas.flatten_after_restart = true;
                        } else {
                            this.flatten_annotations(window, cx);
                        }
                    }
                    this.drain_queued_writes(window, cx);
                    cx.notify();
                    return;
                }
                match written {
                    Ok(name) => {
                        let next = CanvasEdit {
                            base: Some(name),
                            fill: info.edit.fill,
                            ..CanvasEdit::default()
                        };
                        let clear_project_crop = this.project.background.crop.is_some();
                        this.reload_canvas(
                            next,
                            0,
                            Reload::Edit {
                                clear_project_crop,
                                flatten: true,
                            },
                            window,
                            cx,
                        );
                    }
                    Err(error) => this.toast_error(error, window, cx),
                }
                // Writes waiting on the flatten: now, or after the reload it
                // started has its renderer (`renderer_restarted`).
                this.drain_queued_writes(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn apply_canvas_inset(&mut self, inset: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        let inset = inset.min(super::background::MAX_INSET);
        if inset == info.inset {
            self.canvas.pending_preset = None;
            return;
        }
        let clear_project_crop = self.project.background.crop.is_some();
        let mut next = info.edit.clone();
        self.fold_legacy_crop(&mut next, &info);
        self.reload_canvas(
            next,
            inset,
            Reload::Edit {
                clear_project_crop,
                flatten: false,
            },
            window,
            cx,
        );
    }

    /// A crop saved by the older crop dialog lives on the project; carry it
    /// into the canvas edit before the reload clears it.
    fn fold_legacy_crop(&self, next: &mut CanvasEdit, info: &super::CanvasInfo) {
        if next.crop.is_none()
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
    }

    pub(crate) fn canvas_history_applied(
        &mut self,
        redo: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        self.canvas.history.sync_non_canvas(self.history.step());
        let Some(edit) = if redo {
            self.canvas.history.step_redo()
        } else {
            self.canvas.history.step_undo()
        }
        .cloned() else {
            return;
        };
        let inset = self.project.background.inset.min(super::background::MAX_INSET);
        if edit == info.edit && inset == info.inset {
            return;
        }
        // Frames still in flight from the old source would rescale the
        // restored annotations.
        self.canvas.renderer_generation += 1;
        self.reload_canvas(edit, inset, Reload::Restore, window, cx);
    }

    pub(crate) fn remember_canvas_state(&mut self) {
        if let Some(info) = &self.canvas.info {
            self.canvas
                .history
                .record_edit(self.history.step(), info.edit.clone());
        }
    }

    fn reload_canvas(
        &mut self,
        next: CanvasEdit,
        inset: u32,
        mode: Reload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.reloading {
            return;
        }
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        self.canvas.reloading = true;
        cx.notify();

        let bundle = self.bundle.clone();
        let save_edit = next.clone();
        let combine = self.canvas.pending_combine.take();
        let task = cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    save_edit
                        .save(&bundle)
                        .map_err(|error| format!("Could not save the canvas edit: {error}"))?;
                    let source = crate::screenshot_editor::load_source_with_inset(&bundle, Some(inset))?;
                    let info = super::canvas_info(&bundle)
                        .ok_or_else(|| "The canvas edit did not load".to_string())?;
                    Ok::<_, String>((source, info))
                })
                .await;
            let combined = combine.map(|combine| (combine, loaded.is_ok()));
            this.update_in(cx, |this, window, cx| {
                this.canvas.reloading = false;
                if let Some((combine, ok)) = combined {
                    combine.settle_then_refresh(ok, cx);
                }
                match loaded {
                    Ok((source, new_info)) => {
                        this.canvas_source_reloaded(source, info, new_info, mode, window, cx)
                    }
                    Err(error) => {
                        this.canvas.pending_preset = None;
                        // No renderer restart follows a failed reload.
                        this.canvas.flatten_after_restart = false;
                        tracing::error!("applying the canvas edit failed: {error}");
                        let _ = info.edit.save(&this.bundle);
                        this.toast_error(error, window, cx);
                        if std::mem::take(&mut this.canvas.close_after_reload) {
                            this.close_saving_edits(window, cx);
                        }
                        this.drain_queued_writes(window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.canvas.reload_task = Some(task);
    }

    fn canvas_source_reloaded(
        &mut self,
        source: crate::screenshot_editor::LoadedSource,
        old: super::CanvasInfo,
        new: super::CanvasInfo,
        mode: Reload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let image_size = (source.width, source.height);
        if let Reload::Edit {
            clear_project_crop,
            flatten,
        } = mode
        {
            self.end_slider(cx);
            self.finish_annotation_history_edit(window, cx);
            drop_display_position(&mut self.project, self.frame_size);
            let old_frame_to_original = self
                .image_size
                .and_then(|old_size| frame_to_original(&self.project, old_size, self.frame_size, &old));
            if clear_project_crop {
                self.project.background.crop = None;
            }
            if let Some(preset) = self.canvas.pending_preset.take() {
                preset.apply(&mut self.project);
            }
            if flatten {
                self.project.annotations.clear();
            }
            self.project.background.inset = new.inset;
            let (frame, transform) = frame_layout(image_size, &self.project);
            if let Some(to_original) = old_frame_to_original {
                remap_onto(&mut self.project, image_size, &transform, &new, &to_original);
            }
            // The alignment was dropped above: the plain layout is where the
            // capture sits.
            self.previous_transform = Some((frame, transform));
            self.frame_size = frame;
            if self.canvas.history.is_empty() {
                self.canvas
                    .history
                    .reset(self.history.step(), old.edit.clone());
            } else {
                self.canvas.history.sync_non_canvas(self.history.step());
            }
            self.history.record(&self.project);
            self.canvas.info = Some(new);
            self.remember_canvas_state();
        } else {
            let layout = crate::screenshot_editor::laid_out(image_size, &self.project);
            self.frame_size = layout.0;
            self.previous_transform = Some(layout);
            self.canvas.panel.alignment = super::background::Alignment::from_position(
                self.project.background.display_position.as_ref(),
            );
            self.canvas.info = Some(new);
        }
        self.canvas.panel.align_state = None;
        // The annotations are placed for the new source now: a frame the old
        // renderer still sends is never drawn for it.
        self.canvas.renderer_generation += 1;
        let Some(handle) = window.window_handle().downcast::<ScreenshotEditorWindow>() else {
            return;
        };
        cx.spawn(async move |_, cx| {
            crate::screenshot_editor::run_renderer(source, handle, true, cx).await;
        })
        .detach();
    }
}

fn next_flattened_name(bundle: &std::path::Path) -> String {
    (1..)
        .map(|n| format!("flattened-{n}.png"))
        .find(|name| !bundle.join(name).exists())
        .unwrap_or_else(|| "flattened.png".into())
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
            style: None,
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
        let turn = super::super::model::orient_affine((100, 50), 1, false, false);
        let mut list = vec![
            annotation(AnnotationType::Rectangle, 10., 5., 20., 10.),
            annotation(AnnotationType::Arrow, 0., 0., 10., 0.),
        ];
        remap_annotations(&mut list, &turn);
        let rect = &list[0];
        assert_eq!((rect.x, rect.y, rect.width, rect.height), (35., 10., 10., 20.));
        let arrow = &list[1];
        assert_eq!((arrow.x, arrow.y, arrow.width, arrow.height), (50., 0., 0., 10.));
    }

    #[test]
    fn text_keeps_its_size_through_a_quarter_turn() {
        for turns in [1, 3] {
            let turn = super::super::model::orient_affine((100, 50), turns, false, false);
            let mut list = vec![annotation(AnnotationType::Text, 10., 5., 40., 10.)];
            remap_annotations(&mut list, &turn);
            let text = &list[0];
            let center = turn.apply((30., 10.));
            assert_eq!(
                (text.x, text.y, text.width, text.height),
                (center.0 - 20., center.1 - 5., 40., 10.),
                "{turns} quarter turns"
            );
        }
    }

    #[test]
    fn text_takes_the_same_size_from_a_turn_and_resize_in_one_step() {
        let turn = super::super::model::orient_affine((100, 50), 1, false, false);
        let resize = Affine::scale(4., 1.);
        let text = annotation(AnnotationType::Text, 10., 5., 40., 10.);

        let mut at_once = vec![text.clone()];
        remap_annotations(&mut at_once, &resize.after(&turn));
        let mut one_by_one = vec![text];
        remap_annotations(&mut one_by_one, &turn);
        remap_annotations(&mut one_by_one, &resize);

        let size = |list: &[Annotation]| (list[0].width, list[0].height);
        assert_eq!(size(&at_once), size(&one_by_one));
        assert_eq!(size(&at_once), (160., 10.));
    }

    #[test]
    fn turned_text_that_was_on_the_image_stays_on_it() {
        let turn = super::super::model::orient_affine((400, 200), 1, false, false);
        let mut list = vec![
            annotation(AnnotationType::Text, 50., 155., 120., 24.),
            annotation(AnnotationType::Text, -30., 10., 20., 10.),
        ];
        let off_image = turn.apply((-20., 15.));
        remap_annotations_within(&mut list, &turn, Some(((0., 0.), (200., 400.))));
        let label = &list[0];
        assert!(label.x >= 0. && label.x + label.width <= 200., "{label:?}");
        assert_eq!((label.width, label.height), (120., 24.));
        let outside = &list[1];
        assert_eq!(
            (
                outside.x + outside.width / 2.,
                outside.y + outside.height / 2.
            ),
            off_image
        );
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

    #[test]
    fn canvas_history_tracks_edits_with_identical_project_configs_and_branches() {
        let mut project_history =
            crate::editor_edits::ProjectHistory::new(ProjectConfiguration::default());
        let mut canvas_history = CanvasHistory::default();
        let base = CanvasEdit::default();
        let turn_90 = CanvasEdit {
            quarter_turns: 1,
            ..CanvasEdit::default()
        };
        let turn_180 = CanvasEdit {
            quarter_turns: 2,
            ..CanvasEdit::default()
        };
        let cropped = CanvasEdit {
            crop: Some(super::super::model::IRect::new(10, 10, 80, 40)),
            ..CanvasEdit::default()
        };

        canvas_history.record_edit(project_history.step(), base.clone());

        project_history.record(&ProjectConfiguration::default());
        canvas_history.record_edit(project_history.step(), turn_90.clone());

        project_history.record(&ProjectConfiguration::default());
        canvas_history.record_edit(project_history.step(), turn_180.clone());

        assert!(project_history.undo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_undo(), Some(&turn_90));

        assert!(project_history.undo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_undo(), Some(&base));

        assert!(project_history.redo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_redo(), Some(&turn_90));

        let mut padded = ProjectConfiguration::default();
        padded.background.padding = 24.;
        project_history.record(&padded);

        assert!(project_history.undo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_undo(), Some(&turn_90));
        assert!(project_history.redo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_redo(), Some(&turn_90));
        assert!(!project_history.can_redo());

        assert!(project_history.undo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_undo(), Some(&turn_90));

        project_history.record(&ProjectConfiguration::default());
        canvas_history.record_edit(project_history.step(), cropped.clone());
        assert!(project_history.undo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_undo(), Some(&turn_90));
        assert!(project_history.redo().is_some());
        canvas_history.sync_non_canvas(project_history.step());
        assert_eq!(canvas_history.step_redo(), Some(&cropped));
    }

    mod undo_without_annotations {
        use std::path::Path;

        use gpui::AppContext as _;

        use super::*;

        struct Shell(gpui::Entity<ScreenshotEditorWindow>);

        impl gpui::Render for Shell {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                use gpui::{ParentElement as _, Styled as _};
                gpui::div().size_full().child(self.0.clone())
            }
        }

        fn write_bundle(bundle: &Path, size: (u32, u32)) {
            std::fs::create_dir_all(bundle).unwrap();
            image::RgbaImage::from_pixel(size.0, size.1, image::Rgba([20, 40, 60, 255]))
                .save(bundle.join("original.png"))
                .unwrap();
            cap_project::RecordingMeta {
                platform: Some(cap_project::Platform::default()),
                project_path: bundle.to_path_buf(),
                pretty_name: "Shot".into(),
                sharing: None,
                inner: cap_project::RecordingMetaInner::Studio(Box::new(
                    cap_project::StudioRecordingMeta::SingleSegment {
                        segment: cap_project::SingleSegment {
                            display: cap_project::VideoMeta {
                                path: "original.png".into(),
                                fps: 0,
                                start_time: Some(0.0),
                                device_id: None,
                            },
                            camera: None,
                            audio: None,
                            cursor: None,
                        },
                    },
                )),
                upload: None,
            }
            .save_for_project()
            .unwrap();
        }

        #[gpui::test]
        fn undo_and_redo_restore_canvas_geometry_when_project_config_is_unchanged(
            cx: &mut gpui::TestAppContext,
        ) {
            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().join("Shot.cap");
            write_bundle(&bundle, (200, 100));
            crate::screenshot_editor::load_source(&bundle).unwrap();
            let initial_info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();

            let path = bundle.clone();
            let (shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx)))
            });
            let editor = shell.read_with(cx, |shell, _| shell.0.clone());

            let initial_key = editor.update_in(cx, |editor, window, cx| {
                editor.canvas.info = Some(initial_info);
                editor.remember_canvas_state();
                let key = state_key(&editor.project);
                let rotated = CanvasEdit {
                    quarter_turns: 1,
                    ..CanvasEdit::default()
                };
                editor.apply_canvas_edit(rotated, false, window, cx);
                key
            });
            cx.run_until_parked();

            editor.read_with(cx, |editor, _| {
                assert_eq!(state_key(&editor.project), initial_key);
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit.quarter_turns, 1);
            });
            assert_eq!(CanvasEdit::load(&bundle).quarter_turns, 1);

            editor.update_in(cx, |editor, window, cx| {
                editor.undo(window, cx);
            });
            cx.run_until_parked();

            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit.quarter_turns, 0);
            });
            assert_eq!(CanvasEdit::load(&bundle).quarter_turns, 0);

            editor.update_in(cx, |editor, window, cx| {
                editor.redo(window, cx);
            });
            cx.run_until_parked();

            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit.quarter_turns, 1);
            });
            assert_eq!(CanvasEdit::load(&bundle).quarter_turns, 1);
        }

        #[gpui::test]
        fn interleaved_annotations_and_canvas_edits_undo_and_redo_together(
            cx: &mut gpui::TestAppContext,
        ) {
            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().join("Shot.cap");
            write_bundle(&bundle, (200, 100));
            crate::screenshot_editor::load_source(&bundle).unwrap();
            let initial_info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();

            let path = bundle.clone();
            let (shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx)))
            });
            let editor = shell.read_with(cx, |shell, _| shell.0.clone());

            editor.update_in(cx, |editor, window, cx| {
                editor.canvas.info = Some(initial_info);
                editor.remember_canvas_state();
                editor.project.annotations.push(annotation(
                    AnnotationType::Rectangle,
                    10.,
                    10.,
                    30.,
                    20.,
                ));
                editor.history.record(&editor.project);
                let cropped = CanvasEdit {
                    crop: Some(crate::screenshot_canvas::model::IRect::new(10, 10, 120, 60)),
                    ..CanvasEdit::default()
                };
                editor.apply_canvas_edit(cropped, false, window, cx);
            });
            cx.run_until_parked();

            editor.update_in(cx, |editor, _window, _cx| {
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_some());
                assert_eq!(editor.project.annotations.len(), 1);
                let mut second = annotation(AnnotationType::Arrow, 20., 20., 40., 0.);
                second.id = "b".into();
                editor.project.annotations.push(second);
                editor.history.record(&editor.project);
            });

            editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.annotations.len(), 1);
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_some());
            });

            editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.annotations.len(), 1);
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_none());
            });

            editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.project.annotations.is_empty());
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_none());
            });

            editor.update_in(cx, |editor, window, cx| editor.redo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.annotations.len(), 1);
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_none());
            });

            editor.update_in(cx, |editor, window, cx| editor.redo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.annotations.len(), 1);
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_some());
            });

            editor.update_in(cx, |editor, window, cx| editor.redo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.annotations.len(), 2);
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_some());
            });
        }

        #[gpui::test]
        fn crop_rotate_flip_branch_and_reload_guard_and_reopen_stay_in_sync(
            cx: &mut gpui::TestAppContext,
        ) {
            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().join("Shot.cap");
            write_bundle(&bundle, (200, 100));
            crate::screenshot_editor::load_source(&bundle).unwrap();
            let initial_info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();

            let path = bundle.clone();
            let (shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx)))
            });
            let editor = shell.read_with(cx, |shell, _| shell.0.clone());

            let crop_edit = CanvasEdit {
                version: 1,
                crop: Some(crate::screenshot_canvas::model::IRect::new(10, 10, 140, 80)),
                ..CanvasEdit::default()
            };
            let rot_edit = CanvasEdit {
                quarter_turns: 1,
                ..crop_edit.clone()
            };
            let flip_edit = CanvasEdit {
                flip_horizontal: true,
                ..rot_edit.clone()
            };

            editor.update_in(cx, |editor, window, cx| {
                editor.canvas.info = Some(initial_info);
                editor.remember_canvas_state();
                editor.apply_canvas_edit(crop_edit.clone(), false, window, cx);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                editor.apply_canvas_edit(rot_edit.clone(), false, window, cx);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                editor.apply_canvas_edit(flip_edit.clone(), false, window, cx);
            });
            cx.run_until_parked();

            editor.update_in(cx, |editor, window, cx| {
                editor.canvas.reloading = true;
                editor.undo(window, cx);
                editor.redo(window, cx);
                editor.canvas.reloading = false;
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, flip_edit);
                editor.undo(window, cx);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, rot_edit);
                editor.undo(window, cx);
            });
            cx.run_until_parked();

            let branched_edit = CanvasEdit {
                flip_vertical: true,
                ..crop_edit.clone()
            };
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, crop_edit);
                editor.apply_canvas_edit(branched_edit.clone(), false, window, cx);
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(!editor.history.can_redo());
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, branched_edit);
            });

            editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, crop_edit);
                editor.undo(window, cx);
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(
                    editor.canvas.info.as_ref().unwrap().edit,
                    CanvasEdit::default()
                );
                assert!(!editor.history.can_undo());
            });

            editor.update_in(cx, |editor, window, cx| {
                editor.apply_canvas_edit(rot_edit.clone(), false, window, cx);
            });
            cx.run_until_parked();
            assert_eq!(CanvasEdit::load(&bundle), rot_edit);

            let reopen_path = bundle.clone();
            let reopened_info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();
            let (reopened_shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(reopen_path.clone(), window, cx)))
            });
            let reopened = reopened_shell.read_with(cx, |shell, _| shell.0.clone());
            reopened.update_in(cx, |editor, _window, _cx| {
                editor.canvas.info = Some(reopened_info);
                editor.canvas.history.clear();
                editor.remember_canvas_state();
                assert!(!editor.history.can_undo());
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, rot_edit);
            });
        }

        #[test]
        fn canvas_history_enforces_hundred_entry_cap_and_tracks_combine() {
            let mut project_history =
                crate::editor_edits::ProjectHistory::new(ProjectConfiguration::default());
            let mut canvas_history = CanvasHistory::default();
            canvas_history.record_edit(project_history.step(), CanvasEdit::default());

            for i in 1..=105u32 {
                if i % 3 == 0 {
                    let combined = CanvasEdit {
                        layers: vec![crate::screenshot_canvas::model::CanvasLayer {
                            file: format!("combined-{i}.png"),
                            x: 200,
                            y: 0,
                        }],
                        ..CanvasEdit::default()
                    };
                    project_history.record(&ProjectConfiguration::default());
                    canvas_history.record_edit(project_history.step(), combined);
                } else {
                    let mut cfg = ProjectConfiguration::default();
                    cfg.background.padding = f64::from(i);
                    project_history.record(&cfg);
                }
            }

            let mut steps = 0usize;
            while project_history.undo().is_some() {
                canvas_history.sync_non_canvas(project_history.step());
                assert!(canvas_history.step_undo().is_some());
                steps += 1;
            }
            assert_eq!(steps, HISTORY_LIMIT - 1);
            assert!(canvas_history.step_undo().is_none());

            let mut redos = 0usize;
            while project_history.redo().is_some() {
                canvas_history.sync_non_canvas(project_history.step());
                assert!(canvas_history.step_redo().is_some());
                redos += 1;
            }
            assert_eq!(redos, HISTORY_LIMIT - 1);
            assert!(canvas_history.step_redo().is_none());
            assert_eq!(
                canvas_history
                    .entries
                    .last()
                    .and_then(|e| e.layers.first())
                    .map(|layer| layer.file.as_str()),
                Some("combined-105.png")
            );
        }

        #[gpui::test]
        fn canvas_reload_while_slider_paused_preserves_pre_edit_for_undo(
            cx: &mut gpui::TestAppContext,
        ) {
            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().join("Shot.cap");
            write_bundle(&bundle, (200, 100));
            crate::screenshot_editor::load_source(&bundle).unwrap();
            let initial_info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();

            let path = bundle.clone();
            let (shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx)))
            });
            let editor = shell.read_with(cx, |shell, _| shell.0.clone());

            let crop_edit = CanvasEdit {
                version: 1,
                crop: Some(crate::screenshot_canvas::model::IRect::new(10, 10, 140, 80)),
                ..CanvasEdit::default()
            };

            editor.update_in(cx, |editor, window, cx| {
                editor.canvas.info = Some(initial_info);
                editor.remember_canvas_state();
                editor.begin_slider(
                    crate::screenshot_editor::StyleSlider::Padding,
                    gpui::point(gpui::px(0.), gpui::px(0.)),
                    window,
                    cx,
                );
                editor.apply_canvas_edit(crop_edit.clone(), false, window, cx);
            });
            cx.run_until_parked();

            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().edit, crop_edit);
            });

            editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.canvas.info.as_ref().unwrap().edit.crop.is_none());
            });
        }
    }
}
