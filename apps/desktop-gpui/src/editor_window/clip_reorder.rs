use super::*;
use crate::editor_clips;
use cap_project::ClipTransitionType;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ClipBody {
    step: usize,
    intent: Intent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Intent {
    Pressed,
    Outside,
    Transition(Option<(ClipTransitionType, f64)>),
    Reorder { x: f32, scrolling: bool },
}

impl ClipBody {
    pub(super) fn cursor(self) -> gpui::CursorStyle {
        match self.intent {
            Intent::Transition(_) => gpui::CursorStyle::ResizeLeftRight,
            Intent::Outside => gpui::CursorStyle::OperationNotAllowed,
            _ => gpui::CursorStyle::ClosedHand,
        }
    }
}

fn cut(clips: &[timeline::Segment], index: usize) -> Option<f64> {
    match (
        index.checked_sub(1).and_then(|i| clips.get(i)),
        clips.get(index),
    ) {
        (Some(left), Some(right)) => Some((left.end + right.start) / 2.),
        (Some(left), None) => Some(left.end),
        (None, Some(right)) => Some(right.start),
        (None, None) => None,
    }
}

fn insertion(clips: &[timeline::Segment], from: usize, time: f64) -> Option<usize> {
    if from >= clips.len() || !time.is_finite() {
        return None;
    }
    if time < cut(clips, from)? && from > 0 {
        let before = clips[..from].partition_point(|clip| (clip.start + clip.end) / 2. < time);
        Some(before.min(from - 1))
    } else if time >= cut(clips, from + 1)? && from + 1 < clips.len() {
        let after = clips[from + 1..].partition_point(|clip| (clip.start + clip.end) / 2. <= time);
        Some(from + 1 + after.max(1))
    } else {
        None
    }
}

fn pan_delta(x: f32, width: f32) -> f32 {
    let edge = 40_f32.min(width / 4.);
    if edge <= 0. {
        return 0.;
    }
    let pressure = ((x - width + edge).max(0.) - (edge - x).max(0.)) / edge;
    12. * pressure.clamp(-1., 1.) * pressure.abs().min(1.)
}

impl EditorWindow {
    pub(super) fn press_clip_body(
        &mut self,
        index: usize,
        down_x: f32,
        (shift, multi): (bool, bool),
        press_time: f64,
        cx: &mut Context<Self>,
    ) {
        self.drag = Some(Drag {
            track: TrackKind::Clip,
            index,
            kind: DragKind::ClipBody(ClipBody {
                step: self.history.step(),
                intent: Intent::Pressed,
            }),
            down_x,
            origin_x: Some(down_x),
            moved: false,
            threshold: 4.,
            selects_on_click: true,
            shift,
            multi,
            press_time,
            paused: false,
        });
        cx.notify();
    }

    fn clip_body(&self) -> Option<(Drag, ClipBody)> {
        let drag = self.drag?;
        let DragKind::ClipBody(body) = drag.kind else {
            return None;
        };
        Some((drag, body))
    }

    pub(super) fn cancel_clip_body(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((_, body)) = self.clip_body() else {
            return false;
        };
        self.drag = None;
        self.clear_clip_preview(body, cx);
        cx.notify();
        true
    }

    pub(super) fn cancel_pending_clip_drop(&mut self, cx: &mut Context<Self>) {
        if let Some((_, body)) = self.clip_body()
            && !matches!(body.intent, Intent::Transition(_))
        {
            self.cancel_clip_body(cx);
        }
    }

    fn clear_clip_preview(&mut self, body: ClipBody, cx: &mut Context<Self>) {
        if matches!(body.intent, Intent::Transition(_)) {
            self.view.preview_time = None;
            self.publish_project();
            self.invalidate_playhead_chrome(cx);
        }
    }

    fn clip_pointer_time(&self, x: f32, width: f32) -> f64 {
        self.view.transform.position
            + f64::from(x - timeline::content_left()) * self.secs_per_pixel(width)
    }

    pub(super) fn clip_drag_outside(
        &mut self,
        point: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((drag, body)) = self.clip_body() else {
            return false;
        };
        let bounds = self.timeline_scroll.bounds();
        if point.x >= px(0.)
            && point.x <= window.viewport_size().width
            && point.y >= bounds.top() - px(12.)
            && point.y <= bounds.bottom() + px(12.)
        {
            return false;
        }
        if body.intent != Intent::Outside {
            self.drag = Some(Drag {
                moved: true,
                kind: DragKind::ClipBody(ClipBody {
                    intent: Intent::Outside,
                    ..body
                }),
                ..drag
            });
            self.clear_clip_preview(body, cx);
            cx.notify();
        }
        true
    }

    pub(super) fn move_clip_body(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some((drag, mut body)) = self.clip_body() else {
            return;
        };
        if body.step != self.history.step() || self.voiceover_open() {
            self.cancel_clip_body(cx);
            return;
        }
        if drag.shift || self.timeline.clips.len() < 2 {
            return;
        }
        let dx = x - drag.down_x;
        if !drag.moved && dx.abs() <= drag.threshold {
            return;
        }
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let width = f32::from(window.viewport_size().width);
        let time = self.clip_pointer_time(x, width);
        let from = drag.index;
        let was_reordering = matches!(body.intent, Intent::Reorder { .. } | Intent::Outside);
        let reorder = was_reordering
            || insertion(&self.timeline.clips, from, time).is_some()
            || self.clip_pan_position(x, width).is_some();
        if drag.multi && !reorder {
            return;
        }
        let current = if reorder {
            None
        } else {
            timeline.effective_transition(from)
        };
        let initial = current.map_or(0., |transition| transition.duration);
        let next = if reorder || (dx > 0. && initial == 0. && from + 1 < self.timeline.clips.len())
        {
            Intent::Reorder {
                x,
                scrolling: matches!(
                    body.intent,
                    Intent::Reorder {
                        scrolling: true,
                        ..
                    }
                ),
            }
        } else if (dx < 0. || initial > 0.) && editor_clips::can_add_transition(timeline, from) {
            let duration = editor_clips::dragged_transition_duration(
                initial,
                -f64::from(dx) * self.secs_per_pixel(width),
                editor_clips::max_transition_duration(timeline, from),
            );
            if duration == current.map(|transition| transition.duration) {
                Intent::Pressed
            } else {
                let kind = current.map_or_else(Default::default, |transition| transition.kind);
                Intent::Transition(duration.map(|duration| (kind, duration)))
            }
        } else {
            Intent::Pressed
        };
        if next == body.intent {
            return;
        }
        let previous = body;
        body.intent = next;
        self.drag = Some(Drag {
            moved: !matches!(next, Intent::Pressed),
            kind: DragKind::ClipBody(body),
            ..drag
        });
        if previous.cursor() != body.cursor() {
            cx.notify();
        }
        if let Intent::Transition(proposed) = next {
            self.view.preview_time = self.clip_transition_center(from, proposed);
            self.publish_project();
        } else {
            self.clear_clip_preview(previous, cx);
            if !was_reordering && matches!(next, Intent::Reorder { .. }) {
                self.hovered_segment = None;
                if self.view.preview_time.take().is_some() {
                    self.emit_preview_frame();
                }
            }
        }
        self.schedule_clip_pan(window, cx);
        self.invalidate_hover_chrome(cx);
    }

    fn clip_pan_position(&self, x: f32, width: f32) -> Option<f64> {
        let transform = self.view.transform;
        let extent = self.timeline.clips.last()?.end;
        let lane = timeline::content_width(width);
        let shift = f64::from(pan_delta(x - timeline::content_left(), lane))
            * transform.secs_per_pixel(lane);
        let limit = (extent - transform.zoom).max(0.);
        let next = (transform.position + shift).clamp(0., limit.max(transform.position));
        (shift != 0. && next != transform.position).then_some(next)
    }

    fn schedule_clip_pan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((drag, mut body)) = self.clip_body() else {
            return;
        };
        let Intent::Reorder {
            x,
            scrolling: false,
        } = body.intent
        else {
            return;
        };
        if self
            .clip_pan_position(x, f32::from(window.viewport_size().width))
            .is_none()
        {
            return;
        }
        body.intent = Intent::Reorder { x, scrolling: true };
        self.drag = Some(Drag {
            kind: DragKind::ClipBody(body),
            ..drag
        });
        cx.on_next_frame(window, |this, window, cx| {
            let Some((drag, mut body)) = this.clip_body() else {
                return;
            };
            let Intent::Reorder { x, scrolling: true } = body.intent else {
                return;
            };
            if body.step != this.history.step() {
                this.cancel_clip_body(cx);
                return;
            }
            body.intent = Intent::Reorder {
                x,
                scrolling: false,
            };
            this.drag = Some(Drag {
                kind: DragKind::ClipBody(body),
                ..drag
            });
            if let Some(position) =
                this.clip_pan_position(x, f32::from(window.viewport_size().width))
            {
                this.view.transform.position = position;
                this.invalidate_hover_chrome(cx);
                this.schedule_clip_pan(window, cx);
            }
        });
    }

    fn clip_transition_center(
        &self,
        index: usize,
        proposed: Option<(ClipTransitionType, f64)>,
    ) -> Option<f64> {
        let end = self.timeline.clips.get(index.checked_sub(1)?)?.end;
        Some((end - proposed.map_or(0., |(_, d)| d / 2.)).max(0.))
    }

    pub(super) fn preview_clip_transition(&self, config: &mut ProjectConfiguration) {
        let Some((drag, body)) = self.clip_body() else {
            return;
        };
        let Intent::Transition(transition) = body.intent else {
            return;
        };
        if self.history.step() != body.step {
            return;
        }
        let index = drag.index;
        let Some(timeline) = config.timeline.as_mut() else {
            return;
        };
        match transition {
            Some((kind, duration)) => {
                editor_clips::set_clip_transition(timeline, index, kind, duration);
            }
            None => {
                editor_clips::drop_clip_transition(timeline, index);
            }
        }
        cap_project::synchronize_captions(config, &self.clip_display_durations);
    }

    pub(super) fn finish_clip_body(
        &mut self,
        drag: Drag,
        body: ClipBody,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if body.step != self.history.step() || self.voiceover_open() {
            self.clear_clip_preview(body, cx);
            cx.notify();
            return;
        }
        match body.intent {
            Intent::Reorder { x, .. } => {
                let time = self.clip_pointer_time(x, f32::from(window.viewport_size().width));
                if let Some(insert) = insertion(&self.timeline.clips, drag.index, time)
                    && let Some(to) = editor_clips::clip_destination(
                        self.timeline.clips.len(),
                        drag.index,
                        insert,
                    )
                {
                    if self.playing {
                        self.stop_playback(cx);
                    }
                    if self.edit(
                        |timeline| editor_clips::move_clip(timeline, drag.index, insert),
                        window,
                        cx,
                    ) {
                        self.clip_speed = None;
                        self.transition_popover = None;
                        self.transcript.selection = None;
                        self.transcript.hovered_cut = None;
                        self.select_clip_from_panel(to, cx);
                        self.note_edit("clip-reorder", Some(TrackKind::Clip));
                    }
                }
            }
            Intent::Transition(transition) => {
                self.view.preview_time = None;
                self.set_clip_transition(drag.index, transition, window, cx);
                self.on_handle_released(cx);
            }
            Intent::Pressed | Intent::Outside => {}
        }
        cx.notify();
    }
}

impl EditorWindow {
    pub(super) fn render_clip_drag(&self, viewport_width: f32) -> Option<gpui::AnyElement> {
        let (drag, body) = self.clip_body()?;
        let clips = &self.timeline.clips;
        let source = clips.get(drag.index)?;
        let theme = &self.theme.editor;
        let accent = Hsla::from(theme.accent);
        let lane = timeline::content_width(viewport_width);
        let position = self.view.transform.position;
        let scale = self.secs_per_pixel(viewport_width);
        let x_at = |time: f64| ((time - position) / scale) as f32;
        let layer = div()
            .absolute()
            .left(px(timeline::TRACK_GUTTER))
            .right_0()
            .top_0()
            .bottom_0()
            .overflow_hidden();
        let badge = |x: f32, width: f32| {
            let width = width.min(lane);
            div()
                .absolute()
                .top(px(7.))
                .bottom(px(7.))
                .left(px(x.clamp(0., lane - width)))
                .w(px(width))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(8.))
                .bg(theme.pop_bg())
                .border_1()
                .border_color(theme.pop_line())
                .shadow_md()
                .text_color(Hsla::from(theme.text_1))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
        };
        match body.intent {
            Intent::Pressed | Intent::Outside => None,
            Intent::Transition(proposed) => {
                let center = self.clip_transition_center(drag.index, proposed)?;
                let width = (proposed.map_or(0., |(_, duration)| duration) / scale) as f32;
                let label = match proposed {
                    Some((kind, duration)) => format!(
                        "{} · {}",
                        transitions::transition_label(kind),
                        tr::editor::window::clip_menu::transition_seconds(crate::i18n::decimal(
                            (duration * 100.).round() / 100.
                        ))
                    ),
                    None => tr::editor::window::transition::remove().to_owned(),
                };
                let x = x_at(center);
                Some(
                    layer
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(x - width / 2.))
                                .w(px(width.max(2.)))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(accent)
                                .bg(accent.opacity(0.22)),
                        )
                        .child(badge(x - 86., 172.).child(div().min_w_0().truncate().child(label)))
                        .into_any_element(),
                )
            }
            Intent::Reorder { x, .. } => {
                let segments = &self.project.timeline.as_ref()?.segments;
                if drag.index >= segments.len() {
                    return None;
                }
                let pointer = x - timeline::content_left();
                let index = insertion(clips, drag.index, self.clip_pointer_time(x, viewport_width));
                let marker = index.and_then(|i| cut(clips, i)).map(x_at);
                let width = 164.;
                let left = if pointer + width + 12. > lane || marker.is_some_and(|at| at >= pointer)
                {
                    pointer - width - 12.
                } else {
                    pointer + 12.
                };
                let ghost = badge(left, width)
                    .child(
                        svg()
                            .path("icons/grip-vertical.svg")
                            .size(px(14.))
                            .flex_none()
                            .text_color(accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(editor_clips::display_name(segments, drag.index)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(Hsla::from(theme.text_3))
                            .child(editor_clips::format_clip_duration(
                                segments[drag.index].duration(),
                            )),
                    );
                let start = x_at(source.start).max(0.);
                let end = x_at(source.end).min(lane);
                Some(
                    layer
                        .when(end > start, |layer| {
                            layer.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(px(start))
                                    .w(px(end - start))
                                    .rounded(px(10.))
                                    .bg(theme.pop_bg().opacity(0.65)),
                            )
                        })
                        .child(ghost)
                        .children(marker.map(|x| {
                            div()
                                .id("clip-insertion")
                                .debug_selector(|| "clip-insertion".into())
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px((x - 1.5).clamp(0., (lane - 3.).max(0.))))
                                .w(px(3.))
                                .rounded_full()
                                .bg(accent)
                        }))
                        .into_any_element(),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{CaptionSegment, CaptionWord, CaptionsData};

    fn project() -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    {"recordingSegment": 0, "start": 0., "end": 4., "timescale": 1.},
                    {"recordingSegment": 0, "start": 6., "end": 10., "timescale": 2., "volume": 0.4, "hideCursor": true, "name": "Detail"},
                    {"recordingSegment": 1, "start": 0., "end": 3., "timescale": 1.},
                    {"recordingSegment": 1, "start": 3., "end": 5., "timescale": 1.}
                ],
                "zoomSegments": [],
                "audioSegments": [{"start": 10., "end": 16., "path": "assets/voice.wav", "trimStart": 2.}]
            }
        })).unwrap()
    }

    #[test]
    fn clip_reorder_crosses_an_adjacent_cut_and_snaps_to_further_cuts() {
        let clips = timeline::TimelineModel::build(&project(), false, true).clips;
        assert_eq!(insertion(&clips, 0, 3.99), None);
        assert_eq!(insertion(&clips, 0, 4.), Some(2));
        assert_eq!(insertion(&clips, 0, 5.9), Some(2));
        assert_eq!(insertion(&clips, 0, 6.1), Some(2));
        assert_eq!(insertion(&clips, 0, 8.9), Some(3));
        assert_eq!(insertion(&clips, 0, 11.), Some(4));
        assert_eq!(insertion(&clips, 3, 8.9), Some(2));
        assert_eq!(insertion(&clips, 3, 5.9), Some(2));
        assert_eq!(insertion(&clips, 3, 4.), Some(1));
        assert_eq!(insertion(&clips, 3, 0.), Some(0));
        assert_eq!(insertion(&clips, 1, 4.5), None);
        assert_eq!(insertion(&clips, 3, 16.), None);
        assert_eq!(insertion(&clips, 0, f64::NAN), None);
        assert_eq!(insertion(&clips, 4, 0.), None);
        assert_eq!(insertion(&[], 0, 0.), None);
    }

    #[test]
    fn clip_reorder_uses_drawn_boundaries_including_holds_and_overlaps() {
        let mut project = project();
        let config = project.timeline.as_mut().unwrap();
        assert!(editor_clips::set_clip_transition(
            config,
            1,
            ClipTransitionType::CrossFade,
            0.5
        ));
        config.text_segments = serde_json::from_value(serde_json::json!([{
            "start": 1., "end": 3., "layout": "fullscreen", "content": "Pause"
        }]))
        .unwrap();
        let clips = timeline::TimelineModel::build(&project, false, true).clips;
        assert_eq!(cut(&clips, 0), Some(0.));
        assert_eq!(cut(&clips, 1), Some(5.75));
        assert_eq!(cut(&clips, 4), Some(12.5));
        assert_eq!(insertion(&clips, 1, 5.74), Some(0));
        assert_eq!(insertion(&clips, 1, 5.76), None);
        assert_eq!(insertion(&clips, 0, 5.76), Some(2));
        assert_eq!(insertion(&clips, 0, 5.74), None);
    }

    #[test]
    fn clip_reorder_keeps_recording_time_and_independent_tracks_through_history_and_disk() {
        let mut project = project();
        edits::insert_zoom_segment(project.timeline.as_mut().unwrap(), 2., 3., 1.5);
        project.captions = Some(
            CaptionsData {
                source_timed: true,
                segments: vec![CaptionSegment {
                    id: "word".into(),
                    text: "Hello".into(),
                    start: 8.,
                    end: 9.,
                    words: vec![CaptionWord {
                        text: "Hello".into(),
                        start: 8.,
                        end: 9.,
                    }]
                    .into(),
                    recording_clip: None,
                }]
                .into(),
                ..Default::default()
            }
            .into(),
        );
        cap_project::synchronize_captions(&mut project, &[10., 5.]);
        let mut history = ProjectHistory::new(project.clone());
        let clips = timeline::TimelineModel::build(&project, false, true).clips;
        let insert = insertion(&clips, 1, 0.).unwrap();
        assert!(editor_clips::move_clip(
            project.timeline.as_mut().unwrap(),
            1,
            insert
        ));
        cap_project::synchronize_captions(&mut project, &[10., 5.]);
        history.record(&project);
        let before = history.undo().unwrap();
        assert_eq!(before.get_segment_time(1.).unwrap().0, 1.);
        assert_eq!(
            before.timeline.as_ref().unwrap().caption_segments[0].start,
            5.
        );
        let temp = tempfile::tempdir().unwrap();
        history.redo().unwrap().write(temp.path()).unwrap();
        let reopened = ProjectConfiguration::load(temp.path()).unwrap();
        let timeline = reopened.timeline.as_ref().unwrap();
        let (time, moved) = timeline.get_segment_time(1.).unwrap();
        assert_eq!(time, 8.);
        assert_eq!(moved.recording_clip, 0);
        assert_eq!(moved.timescale, 2.);
        assert_eq!(moved.volume, Some(0.4));
        assert_eq!(moved.hide_cursor, Some(true));
        assert_eq!(moved.name.as_deref(), Some("Detail"));
        assert_eq!(timeline.get_segment_time(6.5).unwrap().1.recording_clip, 1);
        assert_eq!(timeline.caption_segments[0].start, 1.);
        assert_eq!(timeline.caption_segments[0].words[0].start, 1.);
        assert_eq!(timeline.zoom_segments[0].start, 2.);
        assert_eq!(timeline.audio_segments[0].start, 10.);
        assert_eq!(timeline.audio_segments[0].trim_start, 2.);
        assert_eq!(timeline.video_duration(), 11.);
        assert_eq!(timeline.duration(), 16.);
    }

    #[test]
    fn clip_reorder_leaves_both_trim_edges_grabbable_on_narrow_clips() {
        let clips = timeline::TimelineModel::build(&project(), false, true).clips;
        for width in [4., 8., 16., 20., 28., 40., 160.] {
            let scale = 2. / width;
            let hit = |x: f64| edits::hit_test(&clips, 0, x, 4., scale);
            assert_eq!(
                hit(-0.5),
                Hit::Handle {
                    index: 0,
                    start: false
                }
            );
            assert_eq!(
                hit(0.5),
                Hit::Handle {
                    index: 1,
                    start: true
                }
            );
            assert_eq!(hit(width / 2.), Hit::Body { index: 1 });
            assert_eq!(
                hit(width - 0.5),
                Hit::Handle {
                    index: 1,
                    start: false
                }
            );
            assert_eq!(
                hit(width + 0.5),
                Hit::Handle {
                    index: 2,
                    start: true
                }
            );
        }
    }

    #[test]
    fn clip_reorder_scrolls_only_at_the_edges_and_caps_the_speed() {
        assert_eq!(pan_delta(-100., 800.), -12.);
        assert_eq!(pan_delta(20., 800.), -3.);
        assert_eq!(pan_delta(40., 800.), 0.);
        assert_eq!(pan_delta(400., 800.), 0.);
        assert_eq!(pan_delta(780., 800.), 3.);
        assert_eq!(pan_delta(1000., 800.), 12.);
        assert_eq!(pan_delta(0., 0.), 0.);
    }
}
