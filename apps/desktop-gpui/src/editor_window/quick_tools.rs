use super::*;
use crate::editor_canvas::{NormRect, norm_rect};
use crate::editor_panels::FieldKey;
use cap_project::{MaskKind, ShapeKind, ZoomMode, ZoomSegment};
use gpui::{AnyElement, CursorStyle};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Zoom,
    Sensitive,
    Highlight,
    Text,
    Arrow,
    Voiceover,
}

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Self::Zoom => tr::editor::quick_tools::zoom(),
            Self::Sensitive => tr::editor::quick_tools::sensitive(),
            Self::Highlight => tr::editor::quick_tools::highlight(),
            Self::Text => tr::editor::quick_tools::add_text(),
            Self::Arrow => tr::editor::shape::kinds::arrow(),
            Self::Voiceover => tr::editor::voiceover::title(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Zoom => "icons/zoom-in.svg",
            Self::Sensitive => "icons/eye-off.svg",
            Self::Highlight => "icons/focus.svg",
            Self::Text => "icons/type.svg",
            Self::Arrow => "icons/arrow-up-right.svg",
            Self::Voiceover => "icons/microphone.svg",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct MaskDrag {
    anchor: XY<f64>,
    current: XY<f64>,
}

impl MaskDrag {
    fn rect(self) -> NormRect {
        NormRect {
            x: self.anchor.x.min(self.current.x),
            y: self.anchor.y.min(self.current.y),
            w: (self.anchor.x - self.current.x).abs(),
            h: (self.anchor.y - self.current.y).abs(),
        }
    }
}

fn frame_point(frame: Bounds<Pixels>, position: Point<Pixels>) -> XY<f64> {
    let axis = |offset: Pixels, extent: Pixels| {
        (f64::from(f32::from(offset)) / f64::from(f32::from(extent)).max(1.)).clamp(0., 1.)
    };
    XY::new(
        axis(position.x - frame.origin.x, frame.size.width),
        axis(position.y - frame.origin.y, frame.size.height),
    )
}

fn zoom_mode(content: NormRect, point: XY<f64>, amount: f64) -> Option<ZoomMode> {
    let axis = |point: f64, start: f64, extent: f64| {
        let fraction = (point - start) / extent;
        if extent <= 0. || !(0.0..=1.0).contains(&fraction) {
            return None;
        }
        let travel = if amount > 1. {
            (fraction * amount - 0.5) / (amount - 1.)
        } else {
            fraction
        };
        Some(travel.clamp(0., 1.) as f32)
    };
    Some(ZoomMode::Manual {
        x: axis(point.x, content.x, content.w)?,
        y: axis(point.y, content.y, content.h)?,
    })
}

fn zoom_range(zooms: &[ZoomSegment], time: f64, total: f64) -> Option<(f64, f64)> {
    let mut left: f64 = 0.;
    let mut right = total;
    for zoom in zooms {
        if zoom.end <= time {
            left = left.max(zoom.end);
        } else if zoom.start > time {
            right = right.min(zoom.start);
        } else {
            return None;
        }
    }
    if right - left < timeline::MIN_NEW_SEGMENT_SECS_WIDTH.min(total) || right <= left {
        return None;
    }
    let start = time.min((right - timeline::MIN_NEW_SEGMENT_SECS_WIDTH).max(left));
    Some((start, (start + 3.).min(right)))
}

impl EditorWindow {
    pub(crate) fn cancel_quick_tool(&mut self, cx: &mut Context<Self>) {
        self.mask_drag = None;
        if self.quick_tool.take().is_some() {
            cx.notify();
        }
    }

    fn tool_active(&self, tool: Tool) -> bool {
        match tool {
            Tool::Arrow => self.shape_tool == Some(ShapeKind::Arrow),
            Tool::Voiceover => self.voiceover_open(),
            _ => self.quick_tool == Some(tool),
        }
    }

    fn choose_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.tool_active(tool);
        self.focus_root(window, cx);
        self.cancel_quick_tool(cx);
        self.arm_shape_tool(None, cx);
        if active {
            return;
        }
        if tool == Tool::Voiceover {
            self.open_voiceover(window, cx);
            return;
        }
        if self.playing {
            self.stop_playback(cx);
        }
        if self.view.preview_time.take().is_some() {
            self.emit_preview_frame();
        }
        self.set_selection(None, cx);
        self.canvas_selection = None;
        if tool == Tool::Arrow {
            self.arm_shape_tool(Some(ShapeKind::Arrow), cx);
        } else {
            self.quick_tool = Some(tool);
        }
        cx.notify();
    }

    fn current_zoom(&self) -> Option<usize> {
        self.project
            .timeline
            .as_ref()?
            .zoom_segments
            .iter()
            .position(|zoom| zoom.start <= self.playhead && self.playhead < zoom.end)
    }

    fn place_zoom(&mut self, point: Option<XY<f64>>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_display()
            || !edits::ensure_timeline(&mut self.project, &self.clip_display_durations)
        {
            self.show_notice(tr::editor::quick_tools::screen_only(), window, cx);
            return;
        }
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let current = self.current_zoom();
        let amount = current
            .map(|i| timeline.zoom_segments[i].amount)
            .unwrap_or_else(|| new_zoom_amount(self.project.auto_zoom_version));
        let mode = match point {
            None => ZoomMode::Auto,
            Some(point) => {
                let Some(layout) = &self.frame_layout else {
                    return;
                };
                let Some(mode) =
                    zoom_mode(norm_rect(layout.display_content, layout), point, amount)
                else {
                    self.show_notice(tr::editor::quick_tools::screen_only(), window, cx);
                    return;
                };
                mode
            }
        };
        let (start, end) = if let Some(index) = current {
            let zoom = &timeline.zoom_segments[index];
            (zoom.start, zoom.end)
        } else if let Some(range) = zoom_range(
            &timeline.zoom_segments,
            self.playhead,
            self.total_duration(),
        ) {
            range
        } else {
            self.show_notice(tr::editor::quick_tools::no_room(), window, cx);
            return;
        };
        let mut index = 0;
        self.cancel_quick_tool(cx);
        let changed = self.edit(
            |timeline| {
                index = current
                    .unwrap_or_else(|| edits::insert_zoom_segment(timeline, start, end, amount));
                let zoom = &mut timeline.zoom_segments[index];
                if zoom.mode == mode && current.is_some() {
                    return false;
                }
                zoom.mode = mode;
                true
            },
            window,
            cx,
        );
        self.set_selection(Some(Selection::single(TrackKind::Zoom, index)), cx);
        if changed {
            let settled = start + ((end - start) * 0.5).min(0.65);
            let reveal = if self.playhead >= end {
                settled
            } else {
                self.playhead.max(settled)
            };
            self.seek_to_time(reveal, cx);
            self.note_edit("point-zoom", Some(TrackKind::Zoom));
        }
    }

    fn place_overlay(
        &mut self,
        tool: Tool,
        center: XY<f64>,
        size: Option<XY<f64>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            return;
        }
        let total = self.total_duration();
        let start = self.playhead.min((total - 0.5).max(0.));
        let end = (start + 3.).min(total);
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let (kind, lane) = if tool == Tool::Text {
            (
                TrackKind::Text,
                edits::free_lane(&timeline.text_segments, start, end),
            )
        } else {
            (
                TrackKind::Mask,
                edits::free_lane(&timeline.mask_segments, start, end),
            )
        };
        let mut index = 0;
        let mut reveal = start;
        self.cancel_quick_tool(cx);
        match kind {
            TrackKind::Text => self.tracks.text = self.tracks.text.max(lane + 1),
            _ => self.tracks.mask = self.tracks.mask.max(lane + 1),
        }
        self.edit(
            |timeline| {
                index = if let Some(size) = size {
                    let mut mask = crate::style_presets::new_mask_segment(start, end, lane);
                    mask.mask_type = if tool == Tool::Sensitive {
                        MaskKind::Sensitive
                    } else {
                        MaskKind::Highlight
                    };
                    mask.center = center;
                    mask.size = size;
                    if tool == Tool::Sensitive {
                        mask.opacity = 1.;
                        mask.fade_duration = 0.;
                    } else {
                        reveal = crate::editor_shapes::reveal_time(
                            start,
                            start,
                            end,
                            mask.fade_duration,
                            mask.fade_duration,
                        );
                    }
                    edits::insert_mask_segment(timeline, mask)
                } else {
                    let mut text = crate::style_presets::new_text_segment(start, end, lane);
                    text.center = center;
                    reveal = crate::editor_shapes::reveal_time(
                        start,
                        start,
                        end,
                        text.animation_in_duration,
                        text.animation_out_duration,
                    );
                    edits::insert_text_segment(timeline, text)
                };
                true
            },
            window,
            cx,
        );
        self.set_selection(Some(Selection::single(kind, index)), cx);
        self.seek_to_time(reveal, cx);
        self.note_edit("canvas-overlay", Some(kind));
        if kind == TrackKind::Text {
            self.switch_panel_tab(crate::editor_side_panel::PanelTab::Style, window, cx);
            let key = FieldKey::TextContent(index);
            self.ensure_field(key, window, cx);
            self.sync_visible_fields(&[key], window, cx);
            if let Some(input) = self.field(key) {
                input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
            }
        }
    }

    pub(super) fn render_quick_tools(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.visual_ready() || self.crop.is_some() {
            return None;
        }
        let theme = self.theme;
        let tools = [
            Tool::Zoom,
            Tool::Sensitive,
            Tool::Highlight,
            Tool::Text,
            Tool::Arrow,
            Tool::Voiceover,
        ];
        let audio = self.is_audio_only() && !self.audio_visuals_enabled();
        let rail = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .rounded(px(12.))
            .p(px(4.))
            .bg(Hsla::from(theme.editor.card_2))
            .border_1()
            .border_color(Hsla::from(theme.editor.line_strong))
            .children(
                tools
                    .into_iter()
                    .filter(|tool| !audio || *tool == Tool::Voiceover)
                    .map(|tool| {
                        let active = self.tool_active(tool);
                        let label = tool.label();
                        let icon = tool.icon();
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .when(
                                !audio
                                    && matches!(
                                        tool,
                                        Tool::Sensitive | Tool::Text | Tool::Voiceover
                                    ),
                                |item| {
                                    item.child(
                                        div()
                                            .w(px(18.))
                                            .h(px(1.))
                                            .my(px(3.))
                                            .bg(Hsla::from(theme.editor.line_strong)),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("canvas-tool-{icon}")))
                                    .role(gpui::Role::Button)
                                    .aria_label(label)
                                    .tab_index(0)
                                    .size(px(29.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |button| button.bg(Hsla::from(theme.blue_9)))
                                    .when(!active, |button| {
                                        button.hover(|style| {
                                            style.bg(Hsla::from(theme.editor.ctl_hover))
                                        })
                                    })
                                    .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                                    .tooltip(move |_, cx| ui::Tooltip::new(&theme, label).view(cx))
                                    .child(svg().path(icon).size(px(16.)).text_color(if active {
                                        gpui::white()
                                    } else {
                                        Hsla::from(theme.editor.text_1)
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.choose_tool(tool, window, cx)
                                    })),
                            )
                    }),
            );
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .px(px(6.))
                .child(rail)
                .into_any_element(),
        )
    }

    pub(super) fn render_tool_hint(&self, tool: Tool, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let hint = match tool {
            Tool::Zoom if self.current_zoom().is_some() => tr::editor::quick_tools::move_zoom(),
            Tool::Zoom => tr::editor::quick_tools::place_zoom(),
            Tool::Sensitive => tr::editor::quick_tools::draw_mask(),
            Tool::Highlight => tr::editor::quick_tools::draw_highlight(),
            Tool::Text => tr::editor::quick_tools::place_text(),
            Tool::Arrow | Tool::Voiceover => tool.label(),
        };
        div()
            .h(px(PLAYER_TOOLBAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .text_size(px(13.))
            .text_color(Hsla::from(theme.editor.text_1))
            .child(
                svg()
                    .path(tool.icon())
                    .size(px(16.))
                    .text_color(Hsla::from(theme.blue_9)),
            )
            .child(div().min_w_0().flex_1().truncate().child(hint))
            .when(tool == Tool::Zoom && self.cursor_capture, |row| {
                row.child(
                    ui::EditorButton::plain(&theme, "quick-zoom-auto")
                        .left_icon("icons/mouse-pointer-2.svg")
                        .label(tr::editor::quick_tools::follow())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.place_zoom(None, window, cx)),
                        ),
                )
            })
            .child(
                ui::EditorButton::plain(&theme, "quick-tool-cancel")
                    .label(tr::common::cancel())
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_quick_tool(cx))),
            )
            .into_any_element()
    }

    pub(super) fn render_tool_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let player = self.player_frame_rect.get()?;
        let frame = player.frame;
        let tool = self.quick_tool?;
        let layer = div()
            .id("quick-tool-surface")
            .absolute()
            .left(frame.origin.x - player.container.origin.x)
            .top(frame.origin.y - player.container.origin.y)
            .w(frame.size.width)
            .h(frame.size.height)
            .overflow_hidden()
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let point = frame_point(frame, event.position);
                    match tool {
                        Tool::Zoom => this.place_zoom(Some(point), window, cx),
                        Tool::Text => this.place_overlay(tool, point, None, window, cx),
                        Tool::Sensitive | Tool::Highlight => {
                            this.mask_drag = Some(MaskDrag {
                                anchor: point,
                                current: point,
                            });
                            cx.notify();
                        }
                        _ => {}
                    }
                }),
            )
            .when_some(self.mask_drag, |layer, drag| {
                let rect = drag.rect();
                layer.child(
                    div()
                        .absolute()
                        .left(frame.size.width * rect.x as f32)
                        .top(frame.size.height * rect.y as f32)
                        .w(frame.size.width * rect.w as f32)
                        .h(frame.size.height * rect.h as f32)
                        .border_2()
                        .border_color(Hsla::from(self.theme.blue_9))
                        .bg(if tool == Tool::Sensitive {
                            gpui::black().opacity(0.8)
                        } else {
                            gpui::white().opacity(0.22)
                        }),
                )
            });
        Some(layer.into_any_element())
    }

    pub(super) fn move_mask_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !event.dragging() {
            self.mask_drag = None;
        } else if let (Some(drag), Some(player)) =
            (&mut self.mask_drag, self.player_frame_rect.get())
        {
            drag.current = frame_point(player.frame, event.position);
        }
        cx.notify();
    }

    pub(super) fn finish_mask_drag(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(mut drag), Some(tool), Some(player)) = (
            self.mask_drag.take(),
            self.quick_tool,
            self.player_frame_rect.get(),
        ) else {
            return;
        };
        drag.current = frame_point(player.frame, position);
        let rect = drag.rect();
        if rect.w * f64::from(f32::from(player.frame.size.width)) < 3.
            || rect.h * f64::from(f32::from(player.frame.size.height)) < 3.
        {
            cx.notify();
            return;
        }
        self.place_overlay(
            tool,
            XY::new(rect.x + rect.w / 2., rect.y + rect.h / 2.),
            Some(XY::new(rect.w, rect.h)),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_zoom_centres_the_click_and_respects_display_edges() {
        let content = NormRect {
            x: 0.125,
            y: 0.25,
            w: 0.75,
            h: 0.5,
        };
        assert_eq!(
            zoom_mode(content, XY::new(0.40625, 0.5625), 2.),
            Some(ZoomMode::Manual { x: 0.25, y: 0.75 })
        );
        assert_eq!(
            zoom_mode(content, XY::new(0.13, 0.75), 2.),
            Some(ZoomMode::Manual { x: 0., y: 1. })
        );
        assert_eq!(zoom_mode(content, XY::new(0.10, 0.5), 2.), None);
        assert_eq!(
            zoom_mode(content, XY::new(0.5, 0.5), 1.),
            Some(ZoomMode::Manual { x: 0.5, y: 0.5 })
        );
    }

    #[test]
    fn a_mask_can_be_drawn_backwards_and_released_outside_the_frame() {
        let frame = Bounds::new(point(px(70.), px(45.)), gpui::size(px(800.), px(400.)));
        let drag = MaskDrag {
            anchor: frame_point(frame, point(px(670.), px(245.))),
            current: frame_point(frame, point(px(10.), px(145.))),
        };
        assert_eq!(
            drag.rect(),
            NormRect {
                x: 0.,
                y: 0.25,
                w: 0.75,
                h: 0.25
            }
        );
    }

    #[test]
    fn new_zooms_never_overwrite_a_neighbour_or_run_past_the_end() {
        let mut project = ProjectConfiguration::default();
        assert!(edits::ensure_timeline(&mut project, &[10.]));
        let timeline = project.timeline.as_mut().unwrap();
        edits::insert_zoom_segment(timeline, 3., 5., 2.);
        edits::insert_zoom_segment(timeline, 5.5, 7., 2.);
        let zooms = &timeline.zoom_segments;
        assert_eq!(zoom_range(zooms, 0., 10.), Some((0., 3.)));
        assert_eq!(zoom_range(zooms, 2.75, 10.), Some((2., 3.)));
        assert_eq!(zoom_range(zooms, 3., 10.), None);
        assert_eq!(zoom_range(zooms, 5.1, 10.), None);
        assert_eq!(zoom_range(zooms, 7., 10.), Some((7., 10.)));
        assert_eq!(zoom_range(zooms, 10., 10.), Some((9., 10.)));
        assert_eq!(zoom_range(&[], 0., 0.4), Some((0., 0.4)));
    }
}
