use super::*;
use crate::editor_edits::{OutputRangeCut, RangeCut, TrimSide};

pub(super) const RANGE_DRAG_PX: f32 = 3.;
const TIMELINE_MENU_WIDTH: f32 = CLIP_MENU_WIDTH;

#[derive(Default)]
pub(super) struct RangeState {
    pub(super) mark_in: Option<f64>,
    pub(super) mark_out: Option<f64>,
    pub(super) mode: bool,
    pub(super) before_fit: Option<(Transform, f64)>,
    pub(super) menu: Option<TimelineMenu>,
    pub(super) group: Vec<Selection>,
    pub(super) pending_add: Option<PendingAdd>,
    marquee: Option<Marquee>,
}

/// A tool's icon, the name it shows when lit, its tooltip and its keys.
type ToolFace = (
    &'static str,
    Option<&'static str>,
    &'static str,
    &'static [&'static str],
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TimelineTool {
    Pointer,
    Select,
    Split,
    Marker,
}

impl TimelineTool {
    pub(super) const ALL: [Self; 4] = [Self::Pointer, Self::Select, Self::Split, Self::Marker];

    fn face(self) -> ToolFace {
        match self {
            Self::Pointer => (
                "icons/mouse-pointer-2.svg",
                None,
                tr::editor::window::transport::pointer(),
                &["Esc"],
            ),
            Self::Select => (
                "icons/timeline-range.svg",
                Some(tr::editor::window::transport::select()),
                tr::editor::window::transport::select_tooltip(),
                &["R"],
            ),
            Self::Split => (
                "icons/scissors.svg",
                Some(tr::editor::window::transport::split()),
                tr::editor::window::transport::split_tooltip(),
                &["S"],
            ),
            Self::Marker => (
                "icons/flag.svg",
                Some(tr::editor::markers::title()),
                tr::editor::markers::mode_tooltip(),
                &[],
            ),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PendingAdd {
    pub(super) kind: TrackKind,
    pub(super) lane: u32,
    pub(super) time: f64,
    pub(super) secs_per_pixel: f64,
}

#[derive(Clone, Copy, Debug)]
struct Marquee {
    start: f64,
    end: f64,
    top: f32,
    bottom: f32,
}

impl RangeState {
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
            "[" | "{" if alt_only || shift_only => {
                self.trim_to_playhead(TrimSide::Start, window, cx)
            }
            "]" | "}" if alt_only || shift_only => self.trim_to_playhead(TrimSide::End, window, cx),
            "z" | "Z" if shift_only => self.zoom_to_fit(window, cx),
            "\\" if bare => self.zoom_to_fit(window, cx),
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

    pub(super) fn timeline_range(&self) -> Option<(f64, f64)> {
        self.range.range(self.total_duration())
    }

    fn range_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_playhead_layer(cx);
        cx.notify();
        window.refresh();
    }

    fn clear_selection_for_range(&mut self, cx: &mut Context<Self>) {
        self.clear_marker_selection();
        self.set_selection(None, cx);
    }

    pub(super) fn mark_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_selection_for_range(cx);
        let time = self.playhead.clamp(0., self.total_duration());
        self.range.mark_in = Some(time);
        if self.range.mark_out.is_some_and(|out| out <= time) {
            self.range.mark_out = None;
        }
        tracing::info!(time = format!("{time:.3}"), "timeline mark in");
        self.range_changed(window, cx);
    }

    pub(super) fn mark_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_selection_for_range(cx);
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

    pub(super) fn begin_range_drag(
        &mut self,
        anchor: f64,
        anchor_y: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        self.scrub = Some(Scrub::Range { anchor, anchor_y });
        self.range.pending_add = None;
        self.clear_selection_for_range(cx);
        self.range.set(anchor, anchor);
        self.view.preview_time = None;
        self.timeline_view.update(cx, |_, cx| cx.notify());
    }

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
            let secs_per_pixel = self.secs_per_pixel(window.viewport_size().width.into());
            let group = rows
                .map(|rows| Self::segments_in(&self.timeline, &rows, start, end, secs_per_pixel))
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
            if self.range.group.len() == 1 {
                let selection = self.range.group.pop();
                self.set_selection(selection, cx);
            }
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
        self.timeline_view.update(cx, |_, cx| cx.notify());
        self.invalidate_playhead_layer(cx);
        cx.notify();
    }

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

    fn segments_in(
        model: &TimelineModel,
        rows: &[TrackRow],
        start: f64,
        end: f64,
        secs_per_pixel: f64,
    ) -> Vec<Selection> {
        let mut group: Vec<Selection> = Vec::new();
        for row in rows {
            let segments = model.segments(row.kind);
            let visible_ends = if row.kind == TrackKind::Keyboard {
                timeline::keyboard_visible_ends(segments, secs_per_pixel)
            } else {
                Vec::new()
            };
            let indices = segments
                .iter()
                .enumerate()
                .filter(|(index, segment)| {
                    let visible_end = visible_ends
                        .get(*index)
                        .copied()
                        .flatten()
                        .unwrap_or(segment.end);
                    segment.lane == row.lane && segment.start < end && visible_end > start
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

    pub(super) fn trim_target(&self) -> Option<TrackKind> {
        let time = self.playhead;
        // Q and W never fall back to the clip while overlay segments are
        // picked: a marquee group or several segments trim nothing.
        if !self.range.group.is_empty() {
            return None;
        }
        if let Some(selection) = self.selection.as_ref()
            && selection.track != TrackKind::Clip
        {
            if selection.indices.len() != 1 {
                return None;
            }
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
        let (start, end, lane) = (segment.start, segment.end, segment.lane);
        let playhead = self.playhead;
        let kept = match side {
            TrimSide::Start => end - playhead,
            TrimSide::End => playhead - start,
        };
        if kept < edits::min_split_duration(kind) {
            return;
        }
        let local = playhead - start;
        let drop = match side {
            TrimSide::Start => index,
            TrimSide::End => index + 1,
        };
        // Moving an edge would leave a caption's word timings behind and
        // squeeze a 3D shot's whole camera move into the shorter shot. Both
        // cut at the playhead instead, which carries words and keyframes
        // over correctly, and drop the far piece.
        let trimmed = match kind {
            TrackKind::Caption => {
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
            }
            TrackKind::ThreeD => self.edit(
                |timeline| {
                    let mut draft = timeline.clone();
                    let done = split_camera3d_segment(&mut draft, index, local)
                        && edits::delete_segments(&mut draft, kind, &[drop]);
                    if done {
                        *timeline = draft;
                    }
                    done
                },
                window,
                cx,
            ),
            _ => self.edit(
                move |timeline| match side {
                    TrimSide::Start => edits::set_segment_start(timeline, kind, index, playhead),
                    TrimSide::End => edits::set_segment_end(timeline, kind, index, playhead),
                },
                window,
                cx,
            ),
        };
        tracing::info!(track = ?kind, side = ?side, trimmed, "timeline segment trim to playhead");
        if trimmed {
            let edge = |segment: &timeline::Segment| match side {
                TrimSide::Start => segment.start,
                TrimSide::End => segment.end,
            };
            let kept = self
                .timeline
                .segments(kind)
                .iter()
                .position(|segment| segment.lane == lane && (edge(segment) - playhead).abs() < 1e-6)
                .unwrap_or(index);
            self.set_selection(Some(Selection::single(kind, kept)), cx);
            self.note_edit("trim-to-playhead", Some(kind));
        }
    }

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

    pub(super) fn zoom_to_fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let total = self.total_duration();
        let fitted = Transform::fit_all(total);
        // The view saved before fitting only comes back while the video is
        // the same length; after a cut it could point past the new end.
        let before = self
            .range
            .before_fit
            .take()
            .filter(|(_, saved_total)| (saved_total - total).abs() < 1e-6)
            .map(|(before, _)| before);
        if self.view.transform == fitted
            && let Some(before) = before
        {
            self.view.transform = before;
            self.note_transform("fit-back", None);
        } else {
            self.range.before_fit = Some((self.view.transform, total));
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
        self.range.before_fit = Some((self.view.transform, self.total_duration()));
        self.view.transform = Transform::fit_range(start, end, self.total_duration());
        self.note_transform("fit-range", None);
        cx.notify();
        window.refresh();
    }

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

    /// The tool the next press on the timeline uses. Select, Split and
    /// Marker each switch the others off, so at most one is on.
    pub(super) fn timeline_tool(&self) -> TimelineTool {
        if self.range.mode {
            TimelineTool::Select
        } else if self.split_mode {
            TimelineTool::Split
        } else if self.markers.mode {
            TimelineTool::Marker
        } else {
            TimelineTool::Pointer
        }
    }

    pub(super) fn pick_timeline_tool(
        &mut self,
        tool: TimelineTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A second press on the lit tool goes back to the pointer, as the
        // separate buttons did.
        let tool = if tool == self.timeline_tool() {
            TimelineTool::Pointer
        } else {
            tool
        };
        match tool {
            TimelineTool::Pointer => {
                if self.range.mode {
                    self.set_range_mode(false, cx);
                }
                if self.split_mode {
                    self.toggle_split_mode(cx);
                }
                if self.markers.mode {
                    self.toggle_marker_mode(cx);
                }
            }
            TimelineTool::Select => self.set_range_mode(true, cx),
            TimelineTool::Split => self.toggle_split_mode(cx),
            TimelineTool::Marker => self.toggle_marker_mode(cx),
        }
        window.refresh();
        cx.notify();
    }

    /// Pointer, Select, Split and Marker in one switch. The lit tool shows
    /// its name; the others are icons named in their tooltips.
    pub(super) fn render_tool_switch(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let ready = self.project_ready();
        let lit = self.timeline_tool();
        let options = TimelineTool::ALL
            .iter()
            .map(|&tool| {
                let (icon, name, tooltip, keys) = tool.face();
                let on = tool == lit;
                let mut option = ui::SegmentOption::icon(icon, on)
                    .disabled(!ready)
                    .tooltip(tooltip, keys);
                if on && !compact {
                    option.label = name.map(SharedString::new_static);
                }
                option
            })
            .collect();
        div()
            .flex_none()
            .debug_selector(|| "transport-tools".into())
            .child(
                ui::SegmentedControl::editor(&theme, "transport-tools", options)
                    .item_padding(px(7.), px(0.))
                    .on_select(cx.listener(|this, index: &usize, window, cx| {
                        let tool = ui::option_at(&TimelineTool::ALL, *index)
                            .unwrap_or(TimelineTool::Pointer);
                        this.pick_timeline_tool(tool, window, cx);
                    })),
            )
            .into_any_element()
    }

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
                ClipMenuTrailing::Gated(keys, hint),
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
        if !self.visual_ready() || self.transport.is_none() || ui::text_input_has_focus(window, cx)
        {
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
        // The Edit menu's items carry the text field's actions. A focused
        // field takes them first; with none focused they land here.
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
    fn a_marquee_only_picks_the_visible_part_of_a_key_press() {
        let key = |start, end| timeline::Segment {
            start,
            end,
            lane: 0,
            detail: timeline::SegmentDetail::Keyboard {
                text: "A".into(),
                typed: true,
                keys: Arc::from([]),
            },
        };
        let model = TimelineModel {
            keyboard: vec![key(0., 5.), key(1., 6.)],
            ..Default::default()
        };
        let rows = [TrackRow {
            kind: TrackKind::Keyboard,
            lane: 0,
        }];
        assert_eq!(
            EditorWindow::segments_in(&model, &rows, 2., 3., 0.01),
            vec![Selection::single(TrackKind::Keyboard, 1)]
        );
    }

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
