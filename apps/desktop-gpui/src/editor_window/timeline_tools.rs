//! The timeline tools long-form editing needs: zoom to fit, a marquee, an
//! in/out range, ripple delete of that range, trim to playhead (Q and W), and
//! a right-click menu that lists every one of them with its key.
//!
//! One drag, one rule. A marquee that touches the video selects that stretch
//! of time: the range, which lives in output seconds like the playhead and
//! spans every track. Deleting it cuts the footage and closes the gap, and
//! the overlay tracks move with the cut the same way they do for any other
//! cut. A marquee drawn over effect rows only selects the segments it touches
//! there, across as many rows as it covers.

use super::*;
use crate::editor_edits::{OutputRangeCut, RangeCut, TrimSide};

/// How far a press on bare timeline has to travel before it becomes a range
/// drag rather than a click that seeks.
pub(super) const RANGE_DRAG_PX: f32 = 3.;
const TIMELINE_MENU_WIDTH: f32 = CLIP_MENU_WIDTH;

#[derive(Default)]
pub(super) struct RangeState {
    pub(super) mark_in: Option<f64>,
    pub(super) mark_out: Option<f64>,
    /// The Select tool: while it is on, a drag anywhere over the tracks marks
    /// a range instead of moving or trimming what is under it.
    pub(super) mode: bool,
    /// The view before zoom to fit, so pressing it again goes back.
    pub(super) before_fit: Option<Transform>,
    pub(super) menu: Option<TimelineMenu>,
    /// Segments a marquee picked up on more than one track, one selection
    /// per track. A marquee on one track becomes the ordinary selection.
    pub(super) group: Vec<Selection>,
    /// The box being dragged over effect rows: its time span and its window
    /// y span. Drawn only while the drag lasts.
    marquee: Option<Marquee>,
}

#[derive(Clone, Copy, Debug)]
struct Marquee {
    start: f64,
    end: f64,
    top: f32,
    bottom: f32,
}

impl RangeState {
    /// The marked range, clamped to the timeline. One mark alone runs to the
    /// timeline's other end, as it does in every editor with In and Out.
    pub(super) fn range(&self, total: f64) -> Option<(f64, f64)> {
        if self.mark_in.is_none() && self.mark_out.is_none() {
            return None;
        }
        let start = self.mark_in.unwrap_or(0.).clamp(0., total.max(0.));
        let end = self.mark_out.unwrap_or(total).clamp(0., total.max(0.));
        (end - start > 1e-3).then_some((start, end))
    }

    fn set(&mut self, a: f64, b: f64) {
        self.mark_in = Some(a.min(b));
        self.mark_out = Some(a.max(b));
    }

    fn clear(&mut self) -> bool {
        let had = self.mark_in.is_some() || self.mark_out.is_some();
        self.mark_in = None;
        self.mark_out = None;
        had
    }
}

#[derive(Clone, Copy)]
pub(super) struct TimelineMenu {
    placement: ClipSpeedMenu,
}

impl EditorWindow {
    // -- Keys -----------------------------------------------------------------

    /// The timeline tools' keys. Runs after the marker keys and before the
    /// editor's own, so Backspace with a range and nothing selected deletes
    /// the range.
    pub(super) fn timeline_tool_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.project_ready() || self.transport.is_none() {
            return false;
        }
        let modifiers = keystroke.modifiers;
        let command = modifiers.platform || modifiers.control;
        let bare = !command && !modifiers.alt && !modifiers.shift;
        let alt_only = modifiers.alt && !command && !modifiers.shift;
        let shift_only = modifiers.shift && !command && !modifiers.alt;
        match keystroke.key.as_str() {
            "i" if bare => self.mark_in(window, cx),
            "o" if bare => self.mark_out(window, cx),
            "x" if alt_only => self.clear_range(window, cx),
            "r" if bare => self.toggle_range_mode(window, cx),
            "q" if bare => self.trim_to_playhead(TrimSide::Start, window, cx),
            "w" if bare => self.trim_to_playhead(TrimSide::End, window, cx),
            // Final Cut's and Resolve's spellings of the same two trims.
            "[" | "{" if alt_only || shift_only => {
                self.trim_to_playhead(TrimSide::Start, window, cx)
            }
            "]" | "}" if alt_only || shift_only => self.trim_to_playhead(TrimSide::End, window, cx),
            "z" | "Z" if shift_only => self.zoom_to_fit(window, cx),
            "\\" if bare => self.zoom_to_fit(window, cx),
            // Cmd+K (Premiere) and Cmd+B (Final Cut, Resolve) cut at the
            // playhead, the same as C.
            "k" | "b" if command && !modifiers.alt && !modifiers.shift => {
                self.split_at_playhead(window, cx);
            }
            "backspace" | "delete"
                if !command
                    && self.selection.is_none()
                    && self.range.group.is_empty()
                    && self.range.range(self.total_duration()).is_some() =>
            {
                self.delete_range(window, cx);
            }
            _ => return false,
        }
        true
    }

    // -- The range -----------------------------------------------------------

    pub(super) fn timeline_range(&self) -> Option<(f64, f64)> {
        self.range.range(self.total_duration())
    }

    fn range_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_playhead_layer(cx);
        cx.notify();
        window.refresh();
    }

    pub(super) fn mark_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let time = self.playhead.clamp(0., self.total_duration());
        self.range.mark_in = Some(time);
        if self.range.mark_out.is_some_and(|out| out <= time) {
            self.range.mark_out = None;
        }
        tracing::info!(time = format!("{time:.3}"), "timeline mark in");
        self.range_changed(window, cx);
    }

    pub(super) fn mark_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let time = self.playhead.clamp(0., self.total_duration());
        self.range.mark_out = Some(time);
        if self.range.mark_in.is_some_and(|start| start >= time) {
            self.range.mark_in = None;
        }
        tracing::info!(time = format!("{time:.3}"), "timeline mark out");
        self.range_changed(window, cx);
    }

    pub(super) fn clear_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.range.clear() {
            tracing::info!("timeline range cleared");
            self.range_changed(window, cx);
        }
    }

    pub(super) fn toggle_range_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_range_mode(!self.range.mode, cx);
        window.refresh();
    }

    pub(super) fn set_range_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.range.mode = on;
        if on {
            self.split_mode = false;
            self.split_preview = None;
            self.markers.mode = false;
        }
        cx.notify();
    }

    /// A press that started on bare timeline (or anywhere, with the Select
    /// tool on, or on the ruler with Cmd held) has become a drag.
    pub(super) fn begin_range_drag(
        &mut self,
        anchor: f64,
        anchor_y: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        self.scrub = Some(Scrub::Range { anchor, anchor_y });
        self.set_selection(None, cx);
        self.range.set(anchor, anchor);
        self.view.preview_time = None;
    }

    /// The marquee moved. Touching the video row (or no row at all, or the
    /// ruler) makes it a range of time; over effect rows only, it selects
    /// the segments it touches there.
    pub(super) fn update_range_drag(
        &mut self,
        (anchor, anchor_y): (f64, Option<f32>),
        (time, y): (f64, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (start, end) = (anchor.min(time), anchor.max(time));
        let rows = anchor_y.map(|anchor_y| self.rows_between(anchor_y.min(y), anchor_y.max(y)));
        let effects_only = rows.as_ref().is_some_and(|rows| {
            !rows.is_empty() && rows.iter().all(|row| row.kind != TrackKind::Clip)
        });
        let had_group = !self.range.group.is_empty();
        if effects_only {
            self.range.clear();
            let group = rows
                .map(|rows| self.segments_in(&rows, start, end))
                .unwrap_or_default();
            self.range.group = group;
            self.range.marquee = anchor_y.map(|anchor_y| Marquee {
                start,
                end,
                top: anchor_y.min(y),
                bottom: anchor_y.max(y),
            });
        } else {
            self.range.group.clear();
            self.range.marquee = None;
            self.range.set(anchor, time);
        }
        if had_group || !self.range.group.is_empty() {
            self.timeline_view.update(cx, |_, cx| cx.notify());
        }
        self.range_changed(window, cx);
    }

    pub(super) fn finish_range_drag(&mut self, cx: &mut Context<Self>) {
        let total = self.total_duration();
        self.range.marquee = None;
        if !self.range.group.is_empty() {
            self.range.clear();
            let picked = self
                .range
                .group
                .iter()
                .map(|selection| (selection.track, selection.indices.len()))
                .collect::<Vec<_>>();
            tracing::info!(picked = ?picked, "timeline marquee selected");
            // One track: hand it to the ordinary selection, so the sidebar
            // and every per-segment shortcut see it.
            if self.range.group.len() == 1 {
                let selection = self.range.group.pop();
                self.set_selection(selection, cx);
            }
            self.timeline_view.update(cx, |_, cx| cx.notify());
        } else {
            match self.range.range(total) {
                Some((start, end)) => tracing::info!(
                    start = format!("{start:.3}"),
                    end = format!("{end:.3}"),
                    "timeline range selected"
                ),
                None => {
                    self.range.clear();
                }
            }
        }
        self.invalidate_playhead_layer(cx);
        cx.notify();
    }

    /// The track rows a window y span crosses, top to bottom.
    fn rows_between(&self, top: f32, bottom: f32) -> Vec<TrackRow> {
        let bounds = self.timeline_scroll.bounds();
        let origin = f32::from(bounds.top()) + f32::from(self.timeline_scroll.offset().y);
        let height = self.timeline.track_height();
        let stride = height + TRACK_ROW_GAP;
        self.timeline
            .rows
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                let row_top = origin + *index as f32 * stride;
                row_top < bottom && row_top + height > top
            })
            .map(|(_, row)| *row)
            .collect()
    }

    /// Every segment on `rows` that overlaps `start..end`, one selection per
    /// track, in timeline order.
    fn segments_in(&self, rows: &[TrackRow], start: f64, end: f64) -> Vec<Selection> {
        let mut group: Vec<Selection> = Vec::new();
        for row in rows {
            let indices = self
                .timeline
                .segments(row.kind)
                .iter()
                .enumerate()
                .filter(|(_, segment)| {
                    segment.lane == row.lane && segment.start < end && segment.end > start
                })
                .map(|(index, _)| index);
            for index in indices {
                match group
                    .iter_mut()
                    .find(|selection| selection.track == row.kind)
                {
                    Some(selection) => selection.indices.push(index),
                    None => group.push(Selection::single(row.kind, index)),
                }
            }
        }
        group
    }

    /// Deletes every segment a marquee picked up across tracks, as one undo
    /// step.
    pub(super) fn delete_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let group = std::mem::take(&mut self.range.group);
        let deleted = self.edit_timeline_project(
            |project| {
                let mut any = false;
                for selection in &group {
                    any |= if selection.track == TrackKind::Caption {
                        delete_caption_segments(project, &selection.indices)
                    } else {
                        project.timeline.as_mut().is_some_and(|timeline| {
                            edits::delete_segments(timeline, selection.track, &selection.indices)
                        })
                    };
                }
                any
            },
            window,
            cx,
        );
        tracing::info!(tracks = group.len(), deleted, "timeline marquee delete");
        if deleted {
            self.note_edit("delete-group", None);
        }
        self.timeline_view.update(cx, |_, cx| cx.notify());
    }

    /// Cuts the range out of the video and closes the gap. All or nothing:
    /// when one clip in the range cannot be cut, nothing is, and a notice
    /// says why.
    pub(super) fn delete_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start, end)) = self.timeline_range() else {
            return;
        };
        let mut outcome = OutputRangeCut::Empty;
        self.edit(
            |timeline| {
                outcome = edits::cut_output_range(timeline, start, end);
                matches!(outcome, OutputRangeCut::Applied(_))
            },
            window,
            cx,
        );
        tracing::info!(
            start = format!("{start:.3}"),
            end = format!("{end:.3}"),
            outcome = ?outcome,
            "timeline range delete"
        );
        match outcome {
            OutputRangeCut::Applied(_) => {
                self.range.clear();
                self.keep_view_on_timeline();
                self.seek_to_time(start, cx);
                self.note_edit("delete-range", Some(TrackKind::Clip));
            }
            OutputRangeCut::Empty => {}
            OutputRangeCut::Refused(reason) => {
                self.show_notice(range_refusal(reason), window, cx);
            }
        }
        self.range_changed(window, cx);
    }

    // -- Trim to playhead ------------------------------------------------------

    /// What Q or W would act on right now: a selected overlay segment the
    /// playhead is inside, or else the clip under the playhead.
    pub(super) fn trim_target(&self) -> Option<TrackKind> {
        let time = self.playhead;
        if let Some(selection) = self.selection.as_ref()
            && selection.track != TrackKind::Clip
            && selection.indices.len() == 1
        {
            let segment = self
                .timeline
                .segments(selection.track)
                .get(selection.indices[0])?;
            return (time > segment.start && time < segment.end).then_some(selection.track);
        }
        let timeline = self.project.timeline.as_ref()?;
        edits::clip_at_output(timeline, time).map(|_| TrackKind::Clip)
    }

    pub(super) fn trim_to_playhead(
        &mut self,
        side: TrimSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let time = self.playhead;
        match self.trim_target() {
            Some(TrackKind::Clip) => {
                let mut outcome = (RangeCut::Empty, None);
                self.edit(
                    |timeline| {
                        outcome = edits::trim_clip_to_playhead(timeline, time, side);
                        outcome.0 == RangeCut::Applied
                    },
                    window,
                    cx,
                );
                tracing::info!(side = ?side, outcome = ?outcome.0, "timeline trim to playhead");
                match outcome {
                    (RangeCut::Applied, landing) => {
                        self.keep_view_on_timeline();
                        if let Some(landing) = landing {
                            self.seek_to_time(landing, cx);
                        }
                        self.note_edit("trim-to-playhead", Some(TrackKind::Clip));
                    }
                    (RangeCut::Empty, _) => {}
                    (reason, _) => self.show_notice(range_refusal(reason), window, cx),
                }
            }
            Some(kind) => self.trim_segment_to_playhead(kind, side, window, cx),
            None => {}
        }
        window.refresh();
    }

    /// Q / W on a selected zoom, text, mask or other overlay segment: cut it
    /// at the playhead and drop the part on the chosen side. One undo step,
    /// and the part that stays is still selected.
    fn trim_segment_to_playhead(
        &mut self,
        kind: TrackKind,
        side: TrimSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .selection
            .as_ref()
            .filter(|selection| selection.track == kind && selection.indices.len() == 1)
            .map(|selection| selection.indices[0])
        else {
            return;
        };
        let Some(segment) = self.timeline.segments(kind).get(index) else {
            return;
        };
        let local = self.playhead - segment.start;
        let drop = match side {
            TrimSide::Start => index,
            TrimSide::End => index + 1,
        };
        // Both halves run on a copy, so a split that works followed by a
        // delete that does not leaves nothing changed.
        let trimmed = if kind == TrackKind::Caption {
            let recording_durations = self.clip_display_durations.clone();
            self.edit_caption_project(
                |project| {
                    let mut draft = project.clone();
                    let done =
                        split_caption_segment(&mut draft, index, local, &recording_durations)
                            && delete_caption_segments(&mut draft, &[drop]);
                    if done {
                        *project = draft;
                    }
                    done
                },
                window,
                cx,
            )
        } else {
            self.edit(
                |timeline| {
                    let mut draft = timeline.clone();
                    let split = if kind == TrackKind::ThreeD {
                        split_camera3d_segment(&mut draft, index, local)
                    } else {
                        edits::split_segment(&mut draft, kind, index, local)
                    };
                    let done = split && edits::delete_segments(&mut draft, kind, &[drop]);
                    if done {
                        *timeline = draft;
                    }
                    done
                },
                window,
                cx,
            )
        };
        tracing::info!(track = ?kind, side = ?side, trimmed, "timeline segment trim to playhead");
        if trimmed {
            self.set_selection(Some(Selection::single(kind, index)), cx);
            self.note_edit("trim-to-playhead", Some(kind));
        }
    }

    // -- Zoom -----------------------------------------------------------------

    /// After a cut shortens the video, a view wider than what is left shrinks
    /// to fit it, so a fitted timeline stays fitted instead of trailing off
    /// into empty space.
    fn keep_view_on_timeline(&mut self) {
        let total = self.total_duration();
        let transform = &mut self.view.transform;
        if transform.zoom > total {
            transform.update_zoom(total, 0., total);
            transform.set_position(0., total);
        } else {
            transform.set_position(transform.position, total);
        }
        self.note_transform("after-cut", None);
    }

    /// Zoom to fit: the whole recording in view. Pressed again before the
    /// view moves, it goes back to where it was.
    pub(super) fn zoom_to_fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fitted = Transform::fit_all(self.total_duration());
        if self.view.transform == fitted
            && let Some(before) = self.range.before_fit.take()
        {
            self.view.transform = before;
            self.note_transform("fit-back", None);
        } else {
            self.range.before_fit = Some(self.view.transform);
            self.view.transform = fitted;
            self.note_transform("fit", None);
        }
        self.view.preview_time = None;
        cx.notify();
        window.refresh();
    }

    pub(super) fn zoom_to_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start, end)) = self.timeline_range() else {
            return;
        };
        self.range.before_fit = Some(self.view.transform);
        self.view.transform = Transform::fit_range(start, end, self.total_duration());
        self.note_transform("fit-range", None);
        cx.notify();
        window.refresh();
    }

    // -- Drawing --------------------------------------------------------------

    /// The range: a tint over every lane, a brighter band along the ruler's
    /// baseline, and a line at each end. Part of the overlay layer, so it
    /// moves with the view without rebuilding the rows.
    pub(super) fn render_range_band(&self, viewport_width: f32) -> Option<gpui::AnyElement> {
        let (start, end) = self.timeline_range()?;
        let content = timeline::content_width(viewport_width);
        let secs_per_pixel = self.view.transform.secs_per_pixel(content);
        let x0 = ((start - self.view.transform.position) / secs_per_pixel) as f32;
        let x1 = ((end - self.view.transform.position) / secs_per_pixel) as f32;
        if !(x0.is_finite() && x1.is_finite()) || x1 < 0. || x0 > content {
            return None;
        }
        let left = x0.max(0.);
        let right = x1.min(content);
        let accent = Hsla::from(self.theme.editor.accent);
        let edge = |x: f32| {
            div()
                .absolute()
                .left(px(TIMELINE_PADDING + TRACK_GUTTER + x))
                .top(px(TIMELINE_TOP_PADDING + TIMELINE_HEADER_HEIGHT - 6.))
                .bottom(px(TIMELINE_BOTTOM_PADDING))
                .w(px(1.))
                .bg(accent.opacity(0.9))
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .absolute()
                        .left(px(TIMELINE_PADDING + TRACK_GUTTER + left))
                        .w(px((right - left).max(1.)))
                        .top(px(TIMELINE_TOP_PADDING + TIMELINE_HEADER_HEIGHT))
                        .bottom(px(TIMELINE_BOTTOM_PADDING))
                        .rounded(px(4.))
                        .bg(accent.opacity(0.12)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(TIMELINE_PADDING + TRACK_GUTTER + left))
                        .w(px((right - left).max(1.)))
                        .top(px(TIMELINE_TOP_PADDING + TIMELINE_HEADER_HEIGHT - 6.))
                        .h(px(5.))
                        .rounded(px(2.))
                        .bg(accent.opacity(0.55)),
                )
                .children((x0 >= 0.).then(|| edge(x0)))
                .children((x1 <= content).then(|| edge(x1 - 1.)))
                .into_any_element(),
        )
    }

    /// The marquee over effect rows while it is dragged: a soft accent box.
    /// Its window y is mapped into the overlay layer, whose top sits the
    /// ruler and the header gap above the first row.
    pub(super) fn render_marquee(&self, viewport_width: f32) -> Option<gpui::AnyElement> {
        let marquee = self.range.marquee?;
        let content = timeline::content_width(viewport_width);
        let secs_per_pixel = self.view.transform.secs_per_pixel(content);
        let x0 = (((marquee.start - self.view.transform.position) / secs_per_pixel) as f32)
            .clamp(0., content);
        let x1 = (((marquee.end - self.view.transform.position) / secs_per_pixel) as f32)
            .clamp(0., content);
        let bounds = self.timeline_scroll.bounds();
        let rows_top = f32::from(bounds.top());
        let layer_top = rows_top
            - (TIMELINE_TOP_PADDING + TIMELINE_HEADER_HEIGHT + timeline::TIMELINE_HEADER_GAP);
        let top = marquee.top.max(rows_top) - layer_top;
        let bottom = marquee.bottom.min(f32::from(bounds.bottom())) - layer_top;
        if !(x0.is_finite() && x1.is_finite()) || bottom <= top {
            return None;
        }
        let accent = Hsla::from(self.theme.editor.accent);
        Some(
            div()
                .absolute()
                .left(px(TIMELINE_PADDING + TRACK_GUTTER + x0))
                .w(px((x1 - x0).max(1.)))
                .top(px(top))
                .h(px(bottom - top))
                .rounded(px(6.))
                .border_1()
                .border_color(accent.opacity(0.8))
                .bg(accent.opacity(0.1))
                .into_any_element(),
        )
    }

    /// The Select tool's toggle, next to Split in the transport bar.
    pub(super) fn render_range_tool_button(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let mode = self.range.mode;
        let button = ui::Button::editor(
            &theme,
            "transport-select",
            if mode {
                ui::ButtonVariant::Primary
            } else {
                ui::ButtonVariant::Gray
            },
            ui::ButtonSize::Sm,
        )
        .icon("icons/timeline-range.svg")
        .radius(px(7.))
        .disabled(!self.project_ready())
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_range_mode(window, cx);
        }));
        let button = if compact {
            button.width(px(26.))
        } else {
            button.label(tr::editor::window::transport::select())
        };
        div()
            .id("transport-select-tooltip")
            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
            .tooltip(move |_, cx| {
                ui::Tooltip::new(&theme, tr::editor::window::transport::select_tooltip())
                    .keys(["R"])
                    .view(cx)
            })
            .child(button)
            .into_any_element()
    }

    /// Zoom to fit, beside the zoom slider.
    pub(super) fn render_fit_button(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let id = "transport-zoom-fit";
        div()
            .id(id)
            .group(SharedString::from(format!("{id}-group")))
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.))
            .flex_none()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
            .active(|this| this.bg(Hsla::from(theme.editor.ctl_active)))
            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
            .tooltip(move |_window, cx| {
                ui::Tooltip::new(&theme, tr::editor::window::timeline_menu::zoom_to_fit())
                    .keys(["shift", "Z"])
                    .view(cx)
            })
            .child(
                svg()
                    .path("icons/timeline-fit.svg")
                    .size(px(16.))
                    .text_color(Hsla::from(theme.editor.text_2))
                    .group_hover(SharedString::from(format!("{id}-group")), move |style| {
                        style.text_color(Hsla::from(theme.editor.text_1))
                    }),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.zoom_to_fit(window, cx);
            }))
            .into_any_element()
    }

    // -- The right-click menu --------------------------------------------------

    pub(super) fn open_timeline_menu(
        &mut self,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.transport.is_none() || !self.project_ready() {
            return;
        }
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        self.clip_speed = None;
        self.text_menu = None;
        self.add_track = None;
        self.range.menu = Some(TimelineMenu {
            placement: clip_menu_placement(0, origin, window.viewport_size(), TIMELINE_MENU_WIDTH),
        });
        cx.notify();
    }

    pub(super) fn close_timeline_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.range.menu.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn render_timeline_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.range.menu?;
        let theme = self.theme;
        let range = self.timeline_range();
        let trim = self.trim_target().is_some();
        let can_split = self.project.timeline.as_ref().is_some_and(|timeline| {
            edits::clip_at_output(timeline, self.view.preview_time.unwrap_or(self.playhead))
                .is_some()
        });
        let selected = !self.range.group.is_empty()
            || self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.track != TrackKind::Clip);
        let divider = || div().h(px(1.)).bg(Hsla::from(theme.editor.line));
        let hint = tr::editor::window::timeline_menu::playhead_hint();
        let row = |id: &'static str,
                   icon: &'static str,
                   label: &'static str,
                   keys: &'static [&'static str],
                   enabled: bool,
                   danger: bool| {
            clip_menu_row(
                &theme,
                id,
                icon,
                label,
                if enabled {
                    ClipMenuTrailing::Keys(keys)
                } else {
                    ClipMenuTrailing::Hint(hint)
                },
                enabled,
                danger,
            )
        };
        let close = |this: &mut Self| this.range.menu = None;

        let mut card = div()
            .id("timeline-menu-popover")
            .absolute()
            .left(menu.placement.left)
            .w(px(TIMELINE_MENU_WIDTH))
            .flex()
            .flex_col()
            .gap(px(2.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.editor.pop_line())
            .bg(theme.editor.pop_bg())
            .p(px(6.))
            .shadow(theme.editor.pop_shadow())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.stop_propagation()),
            );
        card = match menu.placement.anchor {
            ClipMenuAnchor::Above { bottom } => card.bottom(bottom),
            ClipMenuAnchor::Below { top } => card.top(top),
        };

        let mut card = card
            .child(
                row(
                    "timeline-menu-split",
                    "icons/scissors.svg",
                    tr::editor::window::clip_menu::split(),
                    &["C"],
                    can_split,
                    false,
                )
                .when(can_split, |this| {
                    this.on_click(cx.listener(move |this, _, window, cx| {
                        close(this);
                        this.split_at_playhead(window, cx);
                        cx.notify();
                    }))
                }),
            )
            .child(
                row(
                    "timeline-menu-trim-start",
                    "icons/arrow-left-to-line.svg",
                    tr::editor::window::timeline_menu::trim_start(),
                    &["Q"],
                    trim,
                    false,
                )
                .when(trim, |this| {
                    this.on_click(cx.listener(move |this, _, window, cx| {
                        close(this);
                        this.trim_to_playhead(TrimSide::Start, window, cx);
                        cx.notify();
                    }))
                }),
            )
            .child(
                row(
                    "timeline-menu-trim-end",
                    "icons/arrow-right-to-line.svg",
                    tr::editor::window::timeline_menu::trim_end(),
                    &["W"],
                    trim,
                    false,
                )
                .when(trim, |this| {
                    this.on_click(cx.listener(move |this, _, window, cx| {
                        close(this);
                        this.trim_to_playhead(TrimSide::End, window, cx);
                        cx.notify();
                    }))
                }),
            )
            .child(divider())
            .child(
                row(
                    "timeline-menu-mark-in",
                    "icons/timeline-mark-in.svg",
                    tr::editor::window::timeline_menu::mark_in(),
                    &["I"],
                    true,
                    false,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    close(this);
                    this.mark_in(window, cx);
                })),
            )
            .child(
                row(
                    "timeline-menu-mark-out",
                    "icons/timeline-mark-out.svg",
                    tr::editor::window::timeline_menu::mark_out(),
                    &["O"],
                    true,
                    false,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    close(this);
                    this.mark_out(window, cx);
                })),
            );
        if range.is_some() {
            card = card
                .child(
                    row(
                        "timeline-menu-zoom-range",
                        "icons/zoom-in.svg",
                        tr::editor::window::timeline_menu::zoom_to_range(),
                        &[],
                        true,
                        false,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this);
                        this.zoom_to_range(window, cx);
                    })),
                )
                .child(
                    row(
                        "timeline-menu-clear-range",
                        "icons/x-mark.svg",
                        tr::editor::window::timeline_menu::clear_range(),
                        &["alt", "X"],
                        true,
                        false,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this);
                        this.clear_range(window, cx);
                    })),
                )
                .child(
                    row(
                        "timeline-menu-delete-range",
                        "icons/trash.svg",
                        tr::editor::window::timeline_menu::delete_range(),
                        &["backspace"],
                        true,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this);
                        this.delete_range(window, cx);
                    })),
                );
        }
        let mut card = card.child(divider()).child(
            row(
                "timeline-menu-fit",
                "icons/timeline-fit.svg",
                tr::editor::window::timeline_menu::zoom_to_fit(),
                &["shift", "Z"],
                true,
                false,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                close(this);
                this.zoom_to_fit(window, cx);
            })),
        );
        if selected {
            card = card.child(
                row(
                    "timeline-menu-delete",
                    "icons/trash.svg",
                    tr::editor::window::timeline_menu::delete_selected(),
                    &["backspace"],
                    true,
                    true,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    close(this);
                    this.delete_selection(window, cx);
                    cx.notify();
                })),
            );
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("timeline-menu-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_timeline_menu(cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.close_timeline_menu(cx);
                            }),
                        ),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

/// The Timeline menu's commands, which the editor runs while it has focus.
#[derive(Clone, Copy, Debug)]
pub(super) enum TimelineCommand {
    Split,
    TrimStart,
    TrimEnd,
    MarkIn,
    MarkOut,
    ClearRange,
    DeleteRange,
    SelectTool,
    ZoomIn,
    ZoomOut,
    ZoomToFit,
    Undo,
    Redo,
    SelectAll,
}

impl EditorWindow {
    pub(super) fn run_timeline_command(
        &mut self,
        command: TimelineCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A shortcut typed into a field is the field's, never the timeline's.
        if !self.visual_ready() || self.transport.is_none() || ui::text_input_has_focus(window, cx)
        {
            // Not ours: let the action carry on to whoever else wants it.
            cx.propagate();
            return;
        }
        tracing::info!(command = ?command, "timeline command");
        self.range.menu = None;
        match command {
            TimelineCommand::Split => self.split_at_playhead(window, cx),
            TimelineCommand::TrimStart => self.trim_to_playhead(TrimSide::Start, window, cx),
            TimelineCommand::TrimEnd => self.trim_to_playhead(TrimSide::End, window, cx),
            TimelineCommand::MarkIn => self.mark_in(window, cx),
            TimelineCommand::MarkOut => self.mark_out(window, cx),
            TimelineCommand::ClearRange => self.clear_range(window, cx),
            TimelineCommand::DeleteRange => self.delete_range(window, cx),
            TimelineCommand::SelectTool => self.toggle_range_mode(window, cx),
            TimelineCommand::ZoomIn => self.zoom_by(1. / 1.1, self.playhead, cx),
            TimelineCommand::ZoomOut => self.zoom_by(1.1, self.playhead, cx),
            TimelineCommand::ZoomToFit => self.zoom_to_fit(window, cx),
            TimelineCommand::Undo => self.undo(window, cx),
            TimelineCommand::Redo => self.redo(window, cx),
            TimelineCommand::SelectAll => self.select_all_on_track(cx),
        }
        window.refresh();
    }

    /// The menu bar's Timeline items land here. With a handler on the editor
    /// root, macOS enables them only while an editor window has focus.
    pub(super) fn with_timeline_actions(
        &self,
        root: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::menus::timeline as action;
        macro_rules! on {
            ($root:expr, $action:ty, $command:expr) => {
                $root.on_action(cx.listener(|this, _: &$action, window, cx| {
                    this.run_timeline_command($command, window, cx);
                }))
            };
        }
        let root = root.key_context(crate::menus::EDITOR_KEY_CONTEXT);
        let root = on!(root, action::SplitAtPlayhead, TimelineCommand::Split);
        let root = on!(
            root,
            action::TrimStartToPlayhead,
            TimelineCommand::TrimStart
        );
        let root = on!(root, action::TrimEndToPlayhead, TimelineCommand::TrimEnd);
        let root = on!(root, action::MarkIn, TimelineCommand::MarkIn);
        let root = on!(root, action::MarkOut, TimelineCommand::MarkOut);
        let root = on!(root, action::ClearInAndOut, TimelineCommand::ClearRange);
        let root = on!(root, action::DeleteRange, TimelineCommand::DeleteRange);
        let root = on!(root, action::SelectRangeTool, TimelineCommand::SelectTool);
        let root = on!(root, action::ZoomIn, TimelineCommand::ZoomIn);
        let root = on!(root, action::ZoomOut, TimelineCommand::ZoomOut);
        let root = on!(root, action::ZoomToFit, TimelineCommand::ZoomToFit);
        // The Edit menu's Undo, Redo and Select All carry the text field's
        // actions. A focused field handles them first; with none focused
        // they reach the editor and act on the project and the timeline.
        let root = on!(root, crate::ui::text_input::Undo, TimelineCommand::Undo);
        let root = on!(root, crate::ui::text_input::Redo, TimelineCommand::Redo);
        on!(
            root,
            crate::ui::text_input::SelectAll,
            TimelineCommand::SelectAll
        )
    }
}

fn range_refusal(reason: RangeCut) -> &'static str {
    match reason {
        RangeCut::Transition => tr::editor::window::timeline_menu::refused_transition(),
        RangeCut::Hold => tr::editor::window::timeline_menu::refused_hold(),
        RangeCut::LastClip | RangeCut::Applied | RangeCut::Empty => {
            tr::editor::window::timeline_menu::refused_everything()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_mark_runs_to_the_other_end_of_the_timeline() {
        let mut state = RangeState::default();
        assert_eq!(state.range(60.), None);
        state.mark_in = Some(10.);
        assert_eq!(state.range(60.), Some((10., 60.)));
        state.mark_in = None;
        state.mark_out = Some(20.);
        assert_eq!(state.range(60.), Some((0., 20.)));
    }

    #[test]
    fn a_range_is_clamped_to_the_timeline_and_empty_ranges_vanish() {
        let mut state = RangeState::default();
        state.set(50., 90.);
        assert_eq!(state.range(60.), Some((50., 60.)));
        state.set(70., 80.);
        assert_eq!(state.range(60.), None);
        state.set(5., 5.);
        assert_eq!(state.range(60.), None);
        assert!(state.clear());
        assert!(!state.clear());
    }

    #[test]
    fn a_drag_either_way_marks_the_same_range() {
        let mut forwards = RangeState::default();
        let mut backwards = RangeState::default();
        forwards.set(10., 30.);
        backwards.set(30., 10.);
        assert_eq!(forwards.range(60.), backwards.range(60.));
    }
}
