//! The in-progress recording bar -- `in-progress-recording.tsx`, natively.
//!
//! A 320x150 transparent panel whose visible content is a 40px card hugging the
//! bottom: stop button with the elapsed timer on the left, mic indicator and
//! action buttons on the right, a drag handle on the trailing edge. The window
//! itself is a non-activating panel at the maximum window level (see
//! `app_windows`), so the buttons work without pulling focus from whatever is
//! being recorded.

use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Window, div, prelude::FluentBuilder as _, px, svg,
};

use crate::i18n::tr;
use crate::theme::LocaleFont as _;
use crate::{
    devices::CameraOption,
    feeds::{DeviceOrModelID, Feeds, SelectedCamera},
    live_draw::{self, DrawMode, Tool},
    recording::RecordingMode,
    session::{InputKind, InputRequest, Phase, RecordingSession},
    theme::Theme,
    ui,
};

#[cfg(target_os = "linux")]
pub(crate) mod x11_shape;

pub struct ControlsWindow {
    #[cfg(target_os = "linux")]
    shape: Option<std::rc::Rc<x11_shape::Shape>>,
    #[cfg(target_os = "linux")]
    tooltip_button: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    session: Entity<RecordingSession>,
    theme: Theme,
    has_microphone: bool,
    #[cfg(target_os = "linux")]
    confirmation_pending: bool,
    /// Linux: off screen while a screenshot grabs ([`hide_for_capture`]).
    #[cfg(target_os = "linux")]
    hidden_for_capture: bool,
    /// Repaints the timer. An inactive window is repainted lazily by the
    /// platform, so the tick both notifies and asks for a frame explicitly.
    _tick: gpui::Task<()>,
    ticking_live: bool,
    level_bar: Entity<ui::MicrophoneLevel>,
    draw_mode: Entity<DrawMode>,
    /// The window height last asked of the platform: the bar, plus the issue
    /// card, the drawing tools and the settings panel when they are up.
    fitted_height: f32,
    settings_open: bool,
    /// Linux only: free space under the bar's window when the panel opened.
    room_below: f32,
    settings_dismissed_at: Option<std::time::Instant>,
    microphones: Vec<String>,
    cameras: Vec<CameraOption>,
    _enumerate: gpui::Task<()>,
    /// Repaints the marker button once its acknowledgement has played out.
    _marker_settle: gpui::Task<()>,
    marker_seen: Option<std::time::Instant>,
}

/// How long the marker button stays lit after a marker goes in.
const MARKER_ACKNOWLEDGEMENT: Duration = Duration::from_millis(900);

const SETTINGS_ROW_HEIGHT: f32 = 30.;
const SETTINGS_HEADING_HEIGHT: f32 = 26.;
const SETTINGS_DIVIDER_MARGIN: f32 = 4.;
const SETTINGS_PANEL_PADDING: f32 = 4.;
const SETTINGS_PANEL_MAX_HEIGHT: f32 = 360.;
/// The card above the bar keeps this gap to it, like the issue card.
const SETTINGS_PANEL_GAP: f32 = 8.;
const SETTINGS_LINUX_SCREEN_MARGIN: f32 = 8.;
/// The drawing tools' row above the bar, with its gap.
const DRAW_TOOLS_HEIGHT: f32 = 48.;

fn offer_camera_preview(_cx: &gpui::App) -> bool {
    #[cfg(target_os = "linux")]
    if crate::app_windows::clean_capture_active(_cx) {
        return false;
    }
    true
}

/// The panel's height for its rows: the camera preview switch, then each
/// heading with its rows, the dividers between them, padding and border.
/// Longer lists scroll inside the cap.
fn settings_panel_height(
    microphone_rows: usize,
    camera_rows: usize,
    cap: f32,
    preview: bool,
) -> f32 {
    let divider = 1. + 2. * SETTINGS_DIVIDER_MARGIN;
    let preview_height = if preview {
        SETTINGS_ROW_HEIGHT + divider
    } else {
        0.
    };
    let content = preview_height
        + divider
        + 2. * SETTINGS_HEADING_HEIGHT
        + (microphone_rows + camera_rows) as f32 * SETTINGS_ROW_HEIGHT;
    (content + 2. * (SETTINGS_PANEL_PADDING + 1.)).min(cap)
}

/// Linux cannot keep the bar's bottom edge in place while the window grows
/// (X11 resizes from the top-left; Wayland clients cannot place themselves),
/// so there the bar moves down as the panel opens. Growth stays within the
/// room measured below the window when the panel opened, and the panel
/// scrolls instead of pushing Stop off screen.
fn settings_panel_cap(issue: bool, draw_tools: bool, room_below: f32) -> f32 {
    if cfg!(target_os = "linux") {
        let window =
            crate::app_windows::CONTROLS_HEIGHT + room_below.max(0.) - SETTINGS_LINUX_SCREEN_MARGIN;
        (window - controls_height(issue, draw_tools, None) - SETTINGS_PANEL_GAP)
            .clamp(0., SETTINGS_PANEL_MAX_HEIGHT)
    } else {
        SETTINGS_PANEL_MAX_HEIGHT
    }
}

fn separate_rows(issue: bool, drawing: bool, settings_open: bool, room_below: f32) -> (bool, bool) {
    if !cfg!(target_os = "linux") {
        return (issue, drawing);
    }
    if !settings_open {
        return (
            issue,
            drawing && (!issue || room_below >= DRAW_TOOLS_HEIGHT),
        );
    }
    let fits =
        |issue, drawing| settings_panel_cap(issue, drawing, room_below) >= 2. * SETTINGS_ROW_HEIGHT;
    if fits(issue, drawing) {
        (issue, drawing)
    } else {
        (issue && fits(true, false), false)
    }
}

#[cfg(target_os = "linux")]
fn room_below(window: &Window, cx: &gpui::App) -> f32 {
    let Some(display) = window.display(cx) else {
        return 0.;
    };
    f32::from(display.visible_bounds().bottom() - window.bounds().bottom()).max(0.)
}

/// The bar window's height: the bar, the issue card when one is up, the
/// drawing tools while drawing, and the settings panel when it is open.
fn controls_height(issue: bool, draw_tools: bool, settings_panel: Option<f32>) -> f32 {
    let mut height = crate::app_windows::CONTROLS_BAR_HEIGHT;
    if issue {
        height += crate::app_windows::CONTROLS_HEIGHT - crate::app_windows::CONTROLS_BAR_HEIGHT;
    }
    if draw_tools {
        height += DRAW_TOOLS_HEIGHT;
    }
    if let Some(panel) = settings_panel {
        height += panel + SETTINGS_PANEL_GAP;
    }
    height
}

/// The most the bar's window grows past its opening height on Linux: the
/// issue card, the drawing tools and the tallest settings panel.
#[cfg(target_os = "linux")]
pub(crate) fn linux_settings_growth() -> f32 {
    (controls_height(true, true, Some(SETTINGS_PANEL_MAX_HEIGHT))
        - crate::app_windows::CONTROLS_HEIGHT)
        .max(0.)
}

#[derive(Clone, Copy)]
enum DestructiveAction {
    Restart,
    Delete,
}

#[cfg(target_os = "linux")]
fn controls_owner_is_current(owner: gpui::WindowId, window: &Window, cx: &gpui::App) -> bool {
    window.window_handle().window_id() == owner
        && cx
            .try_global::<crate::app_windows::AppWindows>()
            .and_then(|windows| windows.controls)
            .is_some_and(|controls| controls.window_id() == owner)
}

impl ControlsWindow {
    pub fn new(
        session: Entity<RecordingSession>,
        has_microphone: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, false);
        cx.observe_in(&session, window, |this, _, window, cx| {
            if this.settings_open && !matches!(this.session.read(cx).phase, Phase::Recording { .. })
            {
                this.settings_open = false;
            }
            this.fit_window(window, cx);
            this.settle_marker_acknowledgement(window, cx);
            let live = this.timer_is_live(cx);
            if live != this.ticking_live {
                this.ticking_live = live;
                this._tick = Self::spawn_tick(window, cx);
            }
            cx.notify();
            window.refresh();
        })
        .detach();
        let draw_mode = live_draw::mode(cx);
        cx.observe_in(&draw_mode, window, |this, _, window, cx| {
            this.fit_window(window, cx);
            cx.notify();
            window.refresh();
        })
        .detach();
        cx.observe_in(&Feeds::global(cx), window, |this, _, window, cx| {
            this.fit_window(window, cx);
            cx.notify();
            window.refresh();
        })
        .detach();
        let mic_level = Feeds::global(cx).read(cx).mic_level().clone();
        let level_bar = cx.new(|cx| {
            ui::MicrophoneLevel::new(
                ui::MicrophoneLevelKind::RecordingBar,
                &mic_level,
                window,
                cx,
            )
        });

        let mut this = Self {
            #[cfg(target_os = "linux")]
            shape: x11_shape::Shape::new(window, cx),
            #[cfg(target_os = "linux")]
            tooltip_button: Default::default(),
            session,
            theme,
            has_microphone,
            #[cfg(target_os = "linux")]
            confirmation_pending: false,
            #[cfg(target_os = "linux")]
            hidden_for_capture: false,
            _tick: gpui::Task::ready(()),
            ticking_live: false,
            level_bar,
            draw_mode,
            fitted_height: crate::app_windows::CONTROLS_BAR_HEIGHT,
            settings_open: false,
            room_below: crate::app_windows::CONTROLS_BOTTOM_OFFSET as f32,
            settings_dismissed_at: None,
            microphones: Vec::new(),
            cameras: Vec::new(),
            _enumerate: gpui::Task::ready(()),
            _marker_settle: gpui::Task::ready(()),
            marker_seen: None,
        };
        this.ticking_live = this.timer_is_live(cx);
        this._tick = Self::spawn_tick(window, cx);
        // Once the platform window is finished: an issue may already be up.
        cx.defer_in(window, |this, window, cx| this.fit_window(window, cx));
        this
    }

    fn issue(&self, cx: &gpui::App) -> Option<String> {
        let session = self.session.read(cx);
        session
            .error
            .clone()
            .or_else(|| disconnected_issue(session.disconnected_inputs()))
            .or_else(|| session.input_switch_error().map(str::to_owned))
            .or_else(|| {
                (session.paused_for_sleep && session.is_paused())
                    .then(|| tr::controls::paused_for_sleep().to_owned())
            })
            .or_else(|| {
                session
                    .storage_warning
                    .then(|| tr::controls::low_storage().to_owned())
            })
    }

    fn fit_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (issue, draw_tools) = separate_rows(
            self.issue(cx).is_some(),
            self.draw_mode.read(cx).drawing,
            self.settings_open,
            self.room_below,
        );
        let panel = self.settings_open.then(|| {
            let (microphones, cameras) = self.settings_rows(cx);
            settings_panel_height(
                microphones,
                cameras,
                settings_panel_cap(issue, draw_tools, self.room_below),
                offer_camera_preview(cx),
            )
        });
        let height = controls_height(issue, draw_tools, panel);
        if height == self.fitted_height {
            return;
        }
        self.fitted_height = height;
        // Linux has no native frame to grow from the bottom, so the bar's
        // window takes the panel's height through gpui, never shrinking below
        // the height it opened at.
        #[cfg(target_os = "linux")]
        window.resize(gpui::size(
            px(crate::app_windows::CONTROLS_WIDTH),
            px(height.max(crate::app_windows::CONTROLS_HEIGHT)),
        ));
        let Some(native) = crate::platform::native_window(window) else {
            return;
        };
        let scale = window.scale_factor();
        cx.spawn(async move |_, _| {
            crate::app_windows::fit_controls(&native, height, scale);
        })
        .detach();
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The press that dismissed the open panel from outside lands here too.
        if !self.settings_open
            && self
                .settings_dismissed_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(400))
        {
            self.settings_dismissed_at = None;
            return;
        }
        self.settings_open = !self.settings_open;
        #[cfg(target_os = "linux")]
        if self.settings_open {
            self.room_below = room_below(window, cx);
        }
        if self.settings_open {
            self.refresh_devices(window, cx);
        }
        self.fit_window(window, cx);
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            self.fit_window(window, cx);
            cx.notify();
        }
    }

    /// `listAudioDevices` / `listCameras` when the menu opens, off the main
    /// thread. Until it lands the panel lists what the recording is using.
    fn refresh_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.cameras.clone();
        self._enumerate = cx.spawn_in(window, async move |this, cx| {
            let (microphones, cameras) = cx
                .background_executor()
                .spawn(async move {
                    let microphones = match crate::devices::InputSnapshot::microphones() {
                        crate::devices::InputSnapshot::Microphones(microphones) => microphones
                            .into_iter()
                            .map(|microphone| microphone.name)
                            .collect(),
                        crate::devices::InputSnapshot::Cameras(_) => Vec::new(),
                    };
                    let cameras = match crate::devices::InputSnapshot::cameras(&previous) {
                        crate::devices::InputSnapshot::Cameras(cameras) => cameras,
                        crate::devices::InputSnapshot::Microphones(_) => Vec::new(),
                    };
                    (microphones, cameras)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.microphones = microphones;
                this.cameras = cameras;
                this.fit_window(window, cx);
                cx.notify();
            })
            .ok();
        });
    }

    fn timer_is_live(&self, cx: &gpui::App) -> bool {
        matches!(
            self.session.read(cx).phase,
            Phase::Recording { paused: false }
        )
    }

    /// The timer shows whole seconds, so wake just after each one ticks over;
    /// `refresh` (not just `notify`) because this window is usually not the
    /// active one while a recording runs. Respawned whenever the timer starts
    /// or stops running, so a resume lines up with the next second. A paused
    /// or stopping clock does not move, and everything else the bar shows
    /// repaints through the session observer (which also `refresh`es), so it
    /// has no tick at all.
    fn spawn_tick(window: &mut Window, cx: &mut Context<Self>) -> gpui::Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(Some(delay)) = this.update_in(cx, |this, _, cx| {
                    let session = this.session.read(cx);
                    tick_delay(this.timer_is_live(cx), session.elapsed())
                }) else {
                    return;
                };
                cx.background_executor().timer(delay).await;
                if this
                    .update_in(cx, |_, window, cx| {
                        cx.notify();
                        window.refresh();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
    }

    /// `formatTime`, through the editor clock's formatter, so a recording past
    /// an hour reads `H:MM:SS` where the source folds the hours into minutes.
    fn format_elapsed(elapsed: Duration) -> String {
        crate::editor_timeline::format_time(elapsed.as_secs_f64())
    }

    /// Rounds up, so a countdown starts on the full limit and reads 0:00 only
    /// once the recording stops.
    fn format_remaining(left: Duration) -> String {
        crate::editor_timeline::format_time(left.as_secs_f64().ceil())
    }

    fn action_button(
        &self,
        id: &'static str,
        icon: &'static str,
        disabled: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        div()
            .id(id)
            .w(px(28.))
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .when(!disabled, |this| {
                this.hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.06)))
                    .active(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.10)))
            })
            .child(svg().path(icon).size(px(20.)).text_color(if disabled {
                Theme::with_alpha(theme.gray_11, 0.5)
            } else {
                theme.gray_11.into()
            }))
    }

    fn settle_marker_acknowledgement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let added = self.session.read(cx).marker_added_at();
        if added.is_none() || added == self.marker_seen {
            return;
        }
        self.marker_seen = added;
        self._marker_settle = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(MARKER_ACKNOWLEDGEMENT).await;
            this.update_in(cx, |_, window, cx| {
                cx.notify();
                window.refresh();
            })
            .ok();
        });
    }

    /// Studio only: Instant recordings have no editor timeline to mark. The
    /// flag fills and turns blue for a moment after each marker, and the
    /// running count sits on its corner.
    fn render_marker(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let session = self.session.read(cx);
        let available = session.markers_available();
        let count = session.marker_count();
        let lit = session
            .marker_added_at()
            .is_some_and(|added| added.elapsed() < MARKER_ACKNOWLEDGEMENT);
        let shortcut = shortcut_keys(crate::store::RECORDING_MARKER_HOTKEY);

        let icon_color: gpui::Hsla = if !available {
            Theme::with_alpha(theme.gray_11, 0.5)
        } else if lit {
            theme.blue_9.into()
        } else {
            theme.gray_11.into()
        };
        div()
            .id("marker")
            .relative()
            .w(px(28.))
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .when(lit, |this| this.bg(theme.blue_3))
            .when(available && !lit, |this| {
                this.hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.06)))
            })
            .child(
                svg()
                    .path(if lit {
                        "icons/flag-filled.svg"
                    } else {
                        "icons/flag.svg"
                    })
                    .size(px(20.))
                    .text_color(icon_color),
            )
            .when(count > 0, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(0.))
                        .min_w(px(13.))
                        .h(px(13.))
                        .px(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(if lit { theme.blue_9 } else { theme.gray_11 })
                        .text_size(px(9.))
                        .line_height(px(13.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.gray_1)
                        .child(SharedString::from(if count > 99 {
                            "99+".to_string()
                        } else {
                            count.to_string()
                        })),
                )
            })
            .tooltip(move |_, cx| {
                ui::Tooltip::new(&theme, tr::controls::marker::add())
                    .keys(shortcut.clone())
                    .view(cx)
            })
            .when(available, |this| {
                this.active(|style| style.bg(theme.blue_4))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let at = std::time::Instant::now();
                        this.session
                            .update(cx, |session, cx| session.add_marker(at, cx));
                    }))
            })
            .into_any_element()
    }

    /// The pen: draw on screen. Lit while drawing; dimmed with the reason in
    /// its tooltip where the recording cannot carry the strokes.
    fn render_draw(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let availability = live_draw::availability(self.session.read(cx), cx);
        let available = availability.is_ok();
        let drawing = self.draw_mode.read(cx).drawing;
        let (label, keys) = if drawing {
            (tr::controls::draw::stop(), vec!["Esc".to_string()])
        } else if availability == Err(live_draw::Unavailable::WindowRecording) {
            (tr::controls::draw::window_unavailable(), Vec::new())
        } else if availability == Err(live_draw::Unavailable::Desktop) {
            (tr::controls::draw::desktop_unavailable(), Vec::new())
        } else {
            (
                tr::controls::draw::start(),
                shortcut_keys(crate::store::DRAW_HOTKEY),
            )
        };
        let icon_color: gpui::Hsla = if drawing {
            theme.blue_9.into()
        } else if available {
            theme.gray_11.into()
        } else {
            Theme::with_alpha(theme.gray_11, 0.5)
        };
        div()
            .id("draw")
            .w(px(28.))
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .when(drawing, |this| this.bg(theme.blue_3))
            .when(available && !drawing, |this| {
                this.hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.06)))
            })
            .child(
                svg()
                    .path("icons/pencil.svg")
                    .size(px(18.))
                    .text_color(icon_color),
            )
            .tooltip(move |_, cx| ui::Tooltip::new(&theme, label).keys(keys.clone()).view(cx))
            .when(available, |this| {
                this.active(|style| style.bg(theme.blue_4))
                    .on_click(|_, _, cx| live_draw::toggle(cx))
            })
            .into_any_element()
    }

    fn track_buttons(&self, row: gpui::Div) -> gpui::Div {
        #[cfg(target_os = "linux")]
        let row = {
            let hovered = self.tooltip_button.clone();
            row.on_children_prepainted(move |buttons, window, _| {
                let pointer = window.mouse_position();
                if let Some(button) = buttons.into_iter().find(|button| button.contains(&pointer)) {
                    hovered.set(Some(button));
                }
            })
        };
        row
    }

    fn render_draw_tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let mode = self.draw_mode.read(cx);
        let (selected_tool, selected_color, has_ink) = (mode.tool, mode.color, mode.has_ink);
        let divider = || {
            div()
                .w(px(1.))
                .h(px(20.))
                .mx(px(6.))
                .flex_shrink_0()
                .bg(theme.gray_5)
        };
        let tool_label = |tool: Tool| match tool {
            Tool::Pen => tr::controls::draw::pen(),
            Tool::Highlighter => tr::controls::draw::highlighter(),
            Tool::Arrow => tr::controls::draw::arrow(),
            Tool::Rectangle => tr::controls::draw::rectangle(),
        };
        let tools = Tool::ALL.into_iter().map(|tool| {
            let selected = tool == selected_tool;
            let label = tool_label(tool);
            div()
                .id(tool_id(tool))
                .w(px(28.))
                .h(px(32.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .when(selected, |this| this.bg(theme.blue_3))
                .when(!selected, |this| {
                    this.hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.06)))
                        .active(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.10)))
                })
                .child(
                    svg()
                        .path(tool.icon())
                        .size(px(18.))
                        .text_color(if selected {
                            theme.blue_9
                        } else {
                            theme.gray_11
                        }),
                )
                .tooltip(move |_, cx| ui::Tooltip::new(&theme, label).view(cx))
                .on_click(move |_, _, cx| live_draw::set_tool(tool, cx))
        });
        let colors = live_draw::COLORS.iter().enumerate().map(|(index, color)| {
            let selected = index == selected_color;
            let swatch = gpui::rgb(*color);
            div()
                .id(("draw-color", index))
                .w(px(20.))
                .h(px(32.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .on_click(move |_, _, cx| live_draw::set_color(index, cx))
                .child(
                    div()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border(px(2.))
                        .border_color(if selected {
                            Theme::with_alpha(theme.gray_12, 0.85)
                        } else {
                            gpui::transparent_black()
                        })
                        .child(
                            div()
                                .size(px(if selected { 12. } else { 14. }))
                                .rounded_full()
                                .bg(swatch)
                                .border_1()
                                .border_color(Theme::with_alpha(theme.gray_12, 0.15)),
                        ),
                )
        });
        let undo = self
            .action_button("draw-undo", "icons/undo.svg", !has_ink)
            .tooltip(move |_, cx| ui::Tooltip::new(&theme, tr::controls::draw::undo()).view(cx))
            .when(has_ink, |this| {
                this.on_click(|_, _, cx| live_draw::undo(cx))
            });
        let clear = self
            .action_button("draw-clear", "icons/eraser.svg", !has_ink)
            .tooltip(move |_, cx| ui::Tooltip::new(&theme, tr::controls::draw::clear()).view(cx))
            .when(has_ink, |this| {
                this.on_click(|_, _, cx| live_draw::clear(cx))
            });

        div()
            .h(px(40.))
            .mb(px(8.))
            .flex_shrink_0()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .p(px(4.))
            .rounded(px(16.))
            .bg(theme.gray_1)
            .border_1()
            .border_color(theme.gray_5)
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.1),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: false,
            }])
            .children(tools)
            .child(divider())
            .children(colors)
            .child(divider())
            .child(undo)
            .child(clear)
            .map(|row| self.track_buttons(row))
    }

    fn render_stop(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let session = self.session.read(cx);
        let starting = session.phase == Phase::Starting;
        let stopping = session.phase == Phase::Stopping;
        let saving_percent = session.saving_percent.filter(|_| stopping);
        let countdown = session.countdown_remaining();
        let can_stop = (!starting && !stopping) || countdown.is_some();
        #[cfg(target_os = "linux")]
        let (waiting, cancelling) = (
            can_stop && session.waiting_for_capture_source(),
            session.cancelling_start(),
        );
        #[cfg(not(target_os = "linux"))]
        let (waiting, cancelling) = (false, false);
        let label: SharedString = if let Some(countdown) = countdown.filter(|value| *value > 0) {
            countdown.to_string().into()
        } else if waiting {
            tr::common::cancel().into()
        } else if starting {
            tr::controls::stop::starting().into()
        } else if cancelling {
            tr::controls::stop::cancelling().into()
        } else if let Some(percent) = saving_percent {
            tr::controls::stop::saving_percent(percent).into()
        } else if stopping {
            tr::controls::stop::saving().into()
        } else if session.pause_pending() {
            if session.is_paused() {
                tr::controls::stop::resuming()
            } else {
                tr::controls::stop::pausing()
            }
            .into()
        } else if session.is_paused() {
            tr::controls::stop::paused().into()
        } else if session.error.is_some() {
            tr::controls::stop::error().into()
        } else {
            match session.recording_time_left() {
                Some(left) => Self::format_remaining(left),
                None => Self::format_elapsed(session.elapsed()),
            }
            .into()
        };

        div()
            .id("stop")
            .relative()
            .overflow_hidden()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .rounded(px(8.))
            .py(px(4.))
            .px(px(6.))
            .text_color(theme.red_300)
            .when(can_stop, |this| {
                this.hover(|style| style.bg(Theme::with_alpha(theme.red_300, 0.08)))
                    .active(|style| style.bg(Theme::with_alpha(theme.red_300, 0.12)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.session.update(cx, |session, cx| session.stop(cx));
                    }))
            })
            .when(!can_stop, |this| this.opacity(0.6))
            .when_some(saving_percent, |this, percent| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(gpui::relative(f32::from(percent) / 100.))
                        .rounded_l(px(8.))
                        .bg(Theme::with_alpha(theme.red_300, 0.12)),
                )
            })
            .child(
                svg()
                    .path("icons/stop-circle.svg")
                    .size(px(20.))
                    .flex_shrink_0()
                    .text_color(theme.red_300),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(label),
            )
    }

    /// The mic indicator: icon plus the live level track underneath
    /// (`createAudioInputLevel` in the bar: -60..0 dB linear, blue-9 fill on a
    /// gray-10 track). In instant mode with a live mic it doubles as the mute
    /// button -- studio deliberately does not expose mute, since the mic is an
    /// editable track and muted spans would bake zeros in.
    fn render_microphone(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let session = self.session.read(cx);
        let muted = session.mic_muted;
        let can_mute = session.mode() == Some(RecordingMode::Instant)
            && session.has_microphone()
            && matches!(session.phase, Phase::Recording { .. });
        // A Studio recording switched to "No microphone" records no mic from
        // then on; Instant keeps the track and shows it muted instead.
        let has_microphone = self.has_microphone
            && (session.mode() == Some(RecordingMode::Instant)
                || Feeds::global(cx).read(cx).microphone.is_some());
        let disconnected = has_microphone && session.disconnected_inputs().microphone;
        self.level_bar.update(cx, |bar, cx| {
            bar.configure(
                has_microphone && !muted && !disconnected,
                theme.blue_9.into(),
                theme.gray_10.into(),
                cx,
            );
        });

        let icon = if !has_microphone || muted || disconnected {
            "icons/mic-off.svg"
        } else {
            "icons/microphone.svg"
        };
        let icon_color: gpui::Hsla = if muted || disconnected {
            theme.red_9.into()
        } else if has_microphone {
            theme.gray_12.into()
        } else {
            // `IconLucideMicOff text-gray-7`.
            Theme::with_alpha(theme.gray_12, 0.35)
        };

        div()
            .id("microphone")
            .w(px(28.))
            .h(px(32.))
            .flex_shrink_0()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .when(can_mute, |this| {
                this.rounded(px(8.))
                    .hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.06)))
                    .active(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.10)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.session
                            .update(cx, |session, cx| session.toggle_mic_mute(cx));
                    }))
            })
            .child(svg().path(icon).size(px(20.)).text_color(icon_color))
            .when(has_microphone && !muted && !disconnected, |this| {
                this.child(self.level_bar.clone())
            })
    }

    fn confirm_action(
        &mut self,
        action: DestructiveAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, message, accept) = match action {
            DestructiveAction::Restart => (
                tr::controls::confirm::restart_title(),
                tr::controls::confirm::restart_message(),
                tr::controls::confirm::restart(),
            ),
            DestructiveAction::Delete => (
                tr::controls::confirm::delete_title(),
                tr::controls::confirm::delete_message(),
                tr::controls::confirm::delete(),
            ),
        };

        #[cfg(target_os = "linux")]
        {
            let owner = window.window_handle().window_id();
            if self.confirmation_pending
                || window.has_active_prompt()
                || !controls_owner_is_current(owner, window, cx)
            {
                return;
            }
            let session_id = self.session.entity_id();
            let Some(ticket) = self.session.read(cx).confirmation_ticket() else {
                return;
            };
            self.confirmation_pending = true;
            let response = crate::editor_modal::confirm_action(
                title,
                message,
                accept,
                tr::common::cancel(),
                window,
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let confirmed = response.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.confirmation_pending = false;
                    if !confirmed
                        || !controls_owner_is_current(owner, window, cx)
                        || this.session.entity_id() != session_id
                    {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        if !session.confirmation_is_current(&ticket) {
                            return;
                        }
                        match action {
                            DestructiveAction::Restart => session.restart(cx),
                            DestructiveAction::Delete => session.delete(cx),
                        }
                    });
                });
            })
            .detach();
        }

        #[cfg(not(target_os = "linux"))]
        cx.spawn_in(window, async move |this, cx| {
            if !crate::platform::confirm_dialog(title, message, accept, tr::common::cancel(), true)
            {
                return;
            }

            this.update_in(cx, |this, _, cx| {
                this.session.update(cx, |session, cx| match action {
                    DestructiveAction::Restart => session.restart(cx),
                    DestructiveAction::Delete => session.delete(cx),
                });
            })
            .ok();
        })
        .detach();
    }

    fn microphone_choices(&self, cx: &gpui::App) -> Vec<String> {
        let mut choices = self.microphones.clone();
        if let Some(current) = &Feeds::global(cx).read(cx).microphone
            && !choices.contains(current)
        {
            choices.insert(0, current.clone());
        }
        choices
    }

    fn camera_choices(&self, cx: &gpui::App) -> Vec<SelectedCamera> {
        let mut choices: Vec<SelectedCamera> = self
            .cameras
            .iter()
            .map(|camera| SelectedCamera {
                id: camera
                    .model_id
                    .clone()
                    .map(DeviceOrModelID::ModelID)
                    .unwrap_or_else(|| DeviceOrModelID::DeviceID(camera.device_id.clone())),
                label: camera.label.clone(),
                device_id: camera.device_id.clone(),
                model_id: camera.model_id.clone(),
            })
            .collect();
        if let Some(current) = &Feeds::global(cx).read(cx).camera
            && !choices
                .iter()
                .any(|choice| choice.device_id == current.device_id)
        {
            choices.insert(0, current.clone());
        }
        choices
    }

    fn settings_rows(&self, cx: &gpui::App) -> (usize, usize) {
        let session = self.session.read(cx);
        let microphones = if session.microphone_switch_available() {
            self.microphone_choices(cx).len() + 1
        } else {
            0
        };
        let cameras = if session.camera_switch_available() {
            self.camera_choices(cx).len() + 1
        } else {
            0
        };
        (microphones, cameras)
    }

    fn pick_input(&mut self, request: InputRequest, window: &mut Window, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.switch_input(request, cx));
        self.close_settings(window, cx);
    }

    fn render_settings_button(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let available = matches!(self.session.read(cx).phase, Phase::Recording { .. });
        let open = self.settings_open;
        self.action_button("settings", "icons/settings.svg", !available)
            .when(open, |this| this.bg(Theme::with_alpha(theme.gray_12, 0.08)))
            .when(!open, |this| {
                this.tooltip(move |_, cx| {
                    ui::Tooltip::new(&theme, tr::controls::settings::open()).view(cx)
                })
            })
            .when(available, |this| {
                this.on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_settings(window, cx);
                }))
            })
            .into_any_element()
    }

    fn settings_row(
        &self,
        id: SharedString,
        icon: &'static str,
        label: SharedString,
        selected: bool,
        enabled: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        div()
            .id(id)
            .h(px(SETTINGS_ROW_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .rounded(px(8.))
            .when(enabled, |this| {
                this.cursor_pointer()
                    .hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.06)))
                    .active(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.10)))
            })
            .when(!enabled, |this| this.opacity(0.5))
            .child(
                svg()
                    .path(icon)
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(theme.gray_11),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .child(label),
            )
            .when(selected, |this| {
                this.child(
                    svg()
                        .path("icons/check.svg")
                        .size(px(14.))
                        .flex_shrink_0()
                        .text_color(theme.blue_9),
                )
            })
    }

    fn settings_heading(
        &self,
        label: &'static str,
        note: Option<&'static str>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .h(px(SETTINGS_HEADING_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(8.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(theme.gray_11)
                    .child(label),
            )
            .children(note.map(|note| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.gray_10)
                    .child(note)
            }))
    }

    fn settings_divider(&self) -> impl IntoElement {
        div()
            .h(px(1.))
            .my(px(SETTINGS_DIVIDER_MARGIN))
            .mx(px(4.))
            .flex_shrink_0()
            .bg(self.theme.gray_4)
    }

    fn render_settings_panel(
        &self,
        cap: f32,
        inline_issue: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let session = self.session.read(cx);
        let instant = session.mode() == Some(RecordingMode::Instant);
        let pending = session.input_switch_pending();
        let microphone_available = session.microphone_switch_available();
        let camera_available = session.camera_switch_available();
        let microphone_muted = instant && session.mic_muted;
        let started_with_microphone = session.has_microphone();
        let started_with_camera = session.started_with_camera();
        let feeds = Feeds::global(cx).read(cx);
        let selected_microphone = feeds.microphone.clone().filter(|_| !microphone_muted);
        let selected_camera = feeds.camera.as_ref().map(|camera| camera.device_id.clone());
        let has_camera = feeds.camera.is_some();
        let preview_shown = crate::app_windows::camera_preview_shown(cx);
        let microphones = self.microphone_choices(cx);
        let cameras = self.camera_choices(cx);

        let note = |available: bool, started: bool, kind: InputKind| {
            if pending == Some(kind) {
                Some(tr::controls::settings::switching())
            } else if available {
                None
            } else if started {
                Some(tr::controls::settings::locked())
            } else {
                Some(tr::controls::settings::not_in_recording())
            }
        };

        let mut panel = div()
            .id("settings-panel")
            .w_full()
            .max_h(px(cap))
            .mb(px(8.))
            .flex()
            .flex_col()
            .p(px(SETTINGS_PANEL_PADDING))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.gray_5)
            .bg(theme.gray_1)
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.1),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: false,
            }])
            .overflow_y_scroll()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                if this.settings_open {
                    this.settings_dismissed_at = Some(std::time::Instant::now());
                    this.close_settings(window, cx);
                }
            }))
            .when_some(inline_issue, |this, issue| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .p(px(4.))
                        .text_size(px(12.))
                        .text_color(theme.red_11)
                        .child(issue_message(&issue)),
                )
            })
            .when(offer_camera_preview(cx), |panel| {
                panel
                    .child(
                        div()
                            .id("show-camera-preview")
                            .h(px(SETTINGS_ROW_HEIGHT))
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .px(px(8.))
                            .when(!has_camera, |this| this.opacity(0.5))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(theme.gray_12)
                                    .child(tr::controls::settings::show_camera_preview()),
                            )
                            .child(
                                ui::Toggle::glass(
                                    &theme,
                                    "show-camera-preview-toggle",
                                    preview_shown,
                                )
                                .disabled(&theme, !has_camera)
                                .when(has_camera, |toggle| {
                                    toggle.on_click(cx.listener(move |_, _, _, cx| {
                                        crate::app_windows::set_camera_preview_shown(
                                            !preview_shown,
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                }),
                            ),
                    )
                    .child(self.settings_divider())
            })
            .child(self.settings_heading(
                tr::main::device::microphone(),
                note(
                    microphone_available,
                    started_with_microphone,
                    InputKind::Microphone,
                ),
            ));

        if microphone_available {
            let enabled = pending != Some(InputKind::Microphone);
            panel = panel.child(
                self.settings_row(
                    "microphone-none".into(),
                    "icons/mic-off.svg",
                    tr::main::device::no_microphone().into(),
                    selected_microphone.is_none(),
                    enabled,
                )
                .when(enabled, |this| {
                    this.on_click(cx.listener(|this, _, window, cx| {
                        this.pick_input(InputRequest::Microphone(None), window, cx);
                    }))
                }),
            );
            for (index, name) in microphones.into_iter().enumerate() {
                let selected = selected_microphone.as_deref() == Some(name.as_str());
                let chosen = name.clone();
                panel = panel.child(
                    self.settings_row(
                        SharedString::from(format!("microphone-{index}")),
                        "icons/microphone.svg",
                        name.into(),
                        selected,
                        enabled,
                    )
                    .when(enabled, |this| {
                        this.on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_input(
                                InputRequest::Microphone(Some(chosen.clone())),
                                window,
                                cx,
                            );
                        }))
                    }),
                );
            }
        }

        panel = panel
            .child(self.settings_divider())
            .child(self.settings_heading(
                tr::main::device::camera(),
                note(camera_available, started_with_camera, InputKind::Camera),
            ));

        if camera_available {
            let enabled = pending != Some(InputKind::Camera);
            panel = panel.child(
                self.settings_row(
                    "camera-none".into(),
                    "icons/circle-x.svg",
                    tr::main::device::no_camera().into(),
                    selected_camera.is_none(),
                    enabled,
                )
                .when(enabled, |this| {
                    this.on_click(cx.listener(|this, _, window, cx| {
                        this.pick_input(InputRequest::Camera(None), window, cx);
                    }))
                }),
            );
            for (index, camera) in cameras.into_iter().enumerate() {
                let selected = selected_camera.as_deref() == Some(camera.device_id.as_str());
                let label = SharedString::from(camera.label.clone());
                panel = panel.child(
                    self.settings_row(
                        SharedString::from(format!("camera-{index}")),
                        "icons/camera.svg",
                        label,
                        selected,
                        enabled,
                    )
                    .when(enabled, |this| {
                        this.on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_input(InputRequest::Camera(Some(camera.clone())), window, cx);
                        }))
                    }),
                );
            }
        }

        panel
    }

    fn render_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let session = self.session.read(cx);
        let studio = session.mode() == Some(RecordingMode::Studio);
        let draw_offered = live_draw::offered(session);
        let paused = session.is_paused();
        let busy = !matches!(session.phase, Phase::Recording { .. }) || session.pause_unavailable();
        let pause_pending = session.pause_pending();
        let pause_tooltip = if session.pause_uncertain() {
            tr::controls::pause::unconfirmed()
        } else if pause_pending {
            if paused {
                tr::controls::pause::resuming()
            } else {
                tr::controls::pause::pausing()
            }
        } else if paused {
            tr::controls::pause::resume()
        } else {
            tr::controls::pause::pause()
        };

        div()
            .h(px(40.))
            .flex_shrink_0()
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .overflow_hidden()
            .rounded(px(16.))
            .bg(theme.gray_1)
            .border_1()
            .border_color(theme.gray_5)
            .when(paused, |this| this.border_color(theme.amber_6))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.1),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .p(px(4.))
                    .child(self.render_stop(cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .flex_shrink_0()
                            .child(self.render_microphone(cx))
                            .child(
                                self.action_button(
                                    if paused { "resume" } else { "pause" },
                                    if paused {
                                        "icons/play-circle.svg"
                                    } else {
                                        "icons/pause-circle.svg"
                                    },
                                    busy,
                                )
                                .when(paused, |this| {
                                    this.bg(theme.amber_3)
                                        .border_1()
                                        .border_color(theme.amber_6)
                                })
                                .when(pause_pending, |this| this.opacity(0.5))
                                .tooltip(move |_, cx| {
                                    ui::Tooltip::new(&theme, pause_tooltip).view(cx)
                                })
                                .when(!busy, |this| {
                                    this.active(|style| style.bg(theme.amber_6)).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.session
                                                .update(cx, |session, cx| session.toggle_pause(cx));
                                        }),
                                    )
                                }),
                            )
                            .child(
                                self.action_button("restart", "icons/restart.svg", busy)
                                    .when(!busy, |this| {
                                        this.on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_action(
                                                DestructiveAction::Restart,
                                                window,
                                                cx,
                                            );
                                        }))
                                    }),
                            )
                            .child(self.action_button("delete", "icons/trash.svg", busy).when(
                                !busy,
                                |this| {
                                    this.on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_action(DestructiveAction::Delete, window, cx);
                                    }))
                                },
                            ))
                            .when(draw_offered, |this| this.child(self.render_draw(cx)))
                            .when(studio, |this| this.child(self.render_marker(cx)))
                            .child(self.render_settings_button(cx))
                            .map(|row| self.track_buttons(row)),
                    ),
            )
            .child(
                div()
                    .id("drag")
                    .w(px(24.))
                    .flex_shrink_0()
                    .cursor_move()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_r(px(15.))
                    .border_l_1()
                    .border_color(theme.gray_5)
                    .p(px(4.))
                    .hover(|style| style.bg(Theme::with_alpha(theme.gray_12, 0.04)))
                    .on_mouse_down(MouseButton::Left, |_, window, _cx| {
                        #[cfg(target_os = "linux")]
                        if crate::app_windows::controls_drag_locked(_cx)
                            || crate::app_windows::floating::begin_x11_drag(_cx)
                        {
                            return;
                        }
                        window.start_window_move();
                    })
                    .child(
                        svg()
                            .path("icons/more-vertical.svg")
                            .size(px(16.))
                            .text_color(theme.gray_10),
                    ),
            )
    }
}

impl Render for ControlsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        self.tooltip_button.set(None);
        #[cfg(target_os = "linux")]
        if self.hidden_for_capture || crate::app_windows::floating::blank_window(cx) {
            if window.wayland_surface().is_some() {
                window.set_input_region(Some(&[]));
            }
            return div().size_full().into_any_element();
        }
        self.theme.refresh(window, cx, false);
        let mut issue = self.issue(cx);
        let (separate_issue, drawing) = separate_rows(
            issue.is_some(),
            self.draw_mode.read(cx).drawing,
            self.settings_open,
            self.room_below,
        );
        let inline_issue = if separate_issue { None } else { issue.take() };

        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .p(px(12.))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            // `body { font-weight: 500 }` (`ui-solid/src/main.css:189-192`).
            .font_weight(FontWeight::MEDIUM)
            .when(self.settings_open, |this| {
                let cap = settings_panel_cap(separate_issue, drawing, self.room_below);
                this.child(self.render_settings_panel(cap, inline_issue, cx))
            })
            .when_some(issue, |this, issue| {
                this.child(
                    div()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .mb(px(8.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(Theme::with_alpha(self.theme.red_9, 0.4))
                        .bg(self.theme.gray_1)
                        .p(px(8.))
                        .text_size(px(12.))
                        .text_color(self.theme.red_11)
                        .child(
                            svg()
                                .path("icons/triangle-alert.svg")
                                .size(px(20.))
                                .flex_shrink_0()
                                .text_color(self.theme.red_9),
                        )
                        .child(recording_issue_text(issue)),
                )
            })
            .when(drawing, |this| this.child(self.render_draw_tools(cx)))
            .child(self.render_bar(cx));
        #[cfg(target_os = "linux")]
        let content = content.when_some(self.shape.as_ref(), |content, shape| {
            shape.track(content, self.settings_open, drawing)
        });
        #[cfg(target_os = "linux")]
        let content = content.when(window.wayland_surface().is_some(), |content| {
            let settings = self.settings_open;
            content.on_children_prepainted(move |panels, window, _| {
                if settings || window.has_active_prompt() {
                    window.set_input_region(None);
                } else {
                    window.set_input_region(Some(&panels));
                }
            })
        });
        content.into_any_element()
    }
}

/// Screenshots leave the recording bar out on every system. macOS and Windows
/// leave it out of their grabs while it stays on screen; Linux grabs what is on
/// screen, so there the bar steps off screen for a grab (unmapped on X11, an
/// empty frame on Wayland) and comes back once the grab has its pixels.
///
/// One capture's hold on the bar, from [`hide_for_capture`] to
/// [`show_after_capture`]. A hold that outlives its time limit has let go
/// already, and ending it then does nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureHold {
    #[cfg(target_os = "linux")]
    id: Option<u64>,
    /// The bar was on screen: the caller's cue to let a frame land before
    /// grabbing.
    pub was_up: bool,
}

pub fn hide_for_capture(cx: &mut gpui::App) -> CaptureHold {
    #[cfg(target_os = "linux")]
    {
        let (id, was_up) = capture_hold::begin(false, cx);
        CaptureHold {
            id: Some(id),
            was_up,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        CaptureHold::default()
    }
}

/// [`hide_for_capture`] for a picker's freeze grab, held until the picker is
/// up ([`release_picker_hold`]). Returns whether the bar was on screen.
pub fn hide_for_picker(cx: &mut gpui::App) -> bool {
    #[cfg(target_os = "linux")]
    {
        capture_hold::begin(true, cx).1
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        false
    }
}

/// The picker is up, or could not open: its freeze grab is done.
pub fn release_picker_hold(cx: &mut gpui::App) {
    #[cfg(target_os = "linux")]
    capture_hold::end_picker(cx);
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
}

/// The grab `hold` made room for has its pixels.
pub fn show_after_capture(hold: CaptureHold, cx: &mut gpui::App) {
    #[cfg(target_os = "linux")]
    if let Some(id) = hold.id {
        capture_hold::end(id, cx);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (hold, cx);
}

/// A scrolling capture takes its frames from the screen for as long as its
/// worker runs, so the bar stays away from its start (`true`) until its last
/// frame (`false`). Each session's start and end pair up: one whose worker
/// finishes late leaves a newer session's hold in place.
pub fn hold_for_scrolling(held: bool, cx: &mut gpui::App) {
    #[cfg(target_os = "linux")]
    capture_hold::scrolling(held, cx);
    #[cfg(not(target_os = "linux"))]
    let _ = (held, cx);
}

#[cfg(target_os = "linux")]
mod capture_hold {
    use std::time::Duration;

    use gpui::App;

    /// The longest one grab keeps the bar away: the capture ends its hold
    /// itself; this is only for one that never reports back.
    const LONGEST: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct Holds {
        holds: Vec<u64>,
        next: u64,
        /// The hold a picker's freeze grab took.
        picker: Option<u64>,
        /// Scrolling captures whose worker is still taking frames.
        scrolling: u32,
    }

    impl gpui::Global for Holds {}

    impl Holds {
        fn active(&self) -> bool {
            !self.holds.is_empty() || self.scrolling > 0
        }

        fn scrolling(&mut self, held: bool) {
            self.scrolling = if held {
                self.scrolling + 1
            } else {
                self.scrolling.saturating_sub(1)
            };
        }

        fn take(&mut self, picker: bool) -> u64 {
            self.next += 1;
            self.holds.push(self.next);
            if picker {
                self.picker = Some(self.next);
            }
            self.next
        }

        /// Ends `hold`. False when it had ended already.
        fn end(&mut self, hold: u64) -> bool {
            let before = self.holds.len();
            self.holds.retain(|held| *held != hold);
            if self.picker == Some(hold) {
                self.picker = None;
            }
            self.holds.len() != before
        }
    }

    pub(super) fn begin(picker: bool, cx: &mut App) -> (u64, bool) {
        let hold = cx.default_global::<Holds>().take(picker);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(LONGEST).await;
            cx.update(|cx| end(hold, cx));
        })
        .detach();
        (hold, sync(cx))
    }

    pub(super) fn end_picker(cx: &mut App) {
        if let Some(hold) = cx.try_global::<Holds>().and_then(|holds| holds.picker) {
            end(hold, cx);
        }
    }

    pub(super) fn end(hold: u64, cx: &mut App) {
        if cx.has_global::<Holds>() && cx.global_mut::<Holds>().end(hold) {
            sync(cx);
        }
    }

    pub(super) fn scrolling(held: bool, cx: &mut App) {
        cx.default_global::<Holds>().scrolling(held);
        sync(cx);
    }

    /// Takes the bar off screen while any hold is on, and back once none is.
    /// Returns whether this call took it off screen.
    fn sync(cx: &mut App) -> bool {
        if crate::app_windows::floating::protected_x11(cx) {
            return false;
        }
        let hidden = cx.try_global::<Holds>().is_some_and(Holds::active);
        let Some(handle) = cx
            .try_global::<crate::app_windows::AppWindows>()
            .and_then(|windows| windows.controls)
        else {
            return false;
        };
        handle
            .update(cx, |view, window, cx| {
                if view.hidden_for_capture == hidden {
                    return false;
                }
                view.hidden_for_capture = hidden;
                if crate::platform::x11_window_id(window).is_some() {
                    if let Err(error) = crate::platform::set_x11_window_visible(window, !hidden) {
                        tracing::debug!(%error, "recording bar could not leave the screen");
                    }
                } else {
                    // Wayland: the empty frame still takes the pointer, which
                    // would keep a scrolling capture's wheel from the app below.
                    crate::linux_input::set_click_through(window, hidden);
                }
                tracing::info!(hidden, "recording bar for a screenshot");
                cx.notify();
                hidden
            })
            .unwrap_or(false)
    }

    #[cfg(test)]
    mod tests {
        use super::Holds;

        #[test]
        fn the_bar_comes_back_once_every_grab_has_its_pixels() {
            let mut holds = Holds::default();
            let picker = holds.take(true);
            let shot = holds.take(false);
            assert!(holds.active());
            assert!(holds.end(picker));
            assert_eq!(holds.picker, None);
            assert!(holds.active(), "the screenshot still holds the bar");
            assert!(holds.end(shot));
            assert!(!holds.active());
            assert!(!holds.end(shot), "a hold ends once");
        }

        #[test]
        fn a_late_end_leaves_a_newer_capture_holding_the_bar() {
            let mut holds = Holds::default();
            let first = holds.take(false);
            // The first capture's time limit lets go of it.
            assert!(holds.end(first));
            let second = holds.take(false);
            // The first capture reports back late: nothing of the second's goes.
            assert!(!holds.end(first));
            assert!(holds.active());
            assert!(holds.end(second));
            assert!(!holds.active());
        }

        #[test]
        fn a_scrolling_capture_holds_the_bar_until_it_ends() {
            let mut holds = Holds::default();
            holds.scrolling(true);
            let shot = holds.take(false);
            holds.end(shot);
            assert!(holds.active());
            holds.scrolling(false);
            assert!(!holds.active());
        }

        #[test]
        fn an_old_scrolling_worker_ending_late_leaves_the_new_session_holding() {
            let mut holds = Holds::default();
            holds.scrolling(true);
            // Done: the panels close; a new session starts before the old
            // worker has its last frame.
            holds.scrolling(true);
            holds.scrolling(false);
            assert!(holds.active(), "the new session still holds the bar");
            holds.scrolling(false);
            assert!(!holds.active());
            holds.scrolling(false);
            assert!(!holds.active(), "an extra end does not wrap around");
        }
    }
}

fn tool_id(tool: Tool) -> &'static str {
    match tool {
        Tool::Pen => "draw-pen",
        Tool::Highlighter => "draw-highlighter",
        Tool::Arrow => "draw-arrow",
        Tool::Rectangle => "draw-rectangle",
    }
}

fn shortcut_keys(action: &str) -> Vec<String> {
    crate::store::hotkeys_raw()
        .get(action)
        .and_then(crate::store::hotkey_from_value)
        .map(|hotkey| {
            crate::settings_pages::hotkey_display_keys(&hotkey)
                .iter()
                .map(|key| crate::settings_pages::hotkey_key_text(key).to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn recording_issue_text(error: String) -> impl IntoElement + Styled {
    div()
        .id("recording-issue-text")
        .min_w_0()
        .min_h_0()
        .flex_1()
        .max_h(px(56.))
        .overflow_x_scroll()
        .overflow_y_scroll()
        .child(issue_message(&error))
}

fn issue_message(error: &str) -> String {
    if error.contains("Insufficient disk space") && error.contains("Your recording is still paused")
    {
        tr::controls::disk_full_resume().to_owned()
    } else {
        crate::i18n::messages::localize(error)
    }
}

fn disconnected_issue(disconnected: crate::session::DisconnectedInputs) -> Option<String> {
    let lines: Vec<&str> = [
        disconnected
            .microphone
            .then(tr::controls::disconnected::microphone),
        disconnected.camera.then(tr::controls::disconnected::camera),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn tick_delay(live: bool, elapsed: Duration) -> Option<Duration> {
    live.then(|| until_next_second(elapsed))
}

fn until_next_second(elapsed: Duration) -> Duration {
    Duration::from_secs(1)
        .saturating_sub(Duration::from_nanos(u64::from(elapsed.subsec_nanos())))
        .max(Duration::from_millis(20))
}

#[cfg(test)]
mod repaint_tests {
    use super::*;

    #[test]
    fn the_window_grows_for_the_issue_the_drawing_tools_and_the_settings_panel() {
        let bar = crate::app_windows::CONTROLS_BAR_HEIGHT;
        let with_issue = crate::app_windows::CONTROLS_HEIGHT;
        assert_eq!(controls_height(false, false, None), bar);
        assert_eq!(controls_height(true, false, None), with_issue);
        let panel = settings_panel_height(3, 2, SETTINGS_PANEL_MAX_HEIGHT, true);
        assert_eq!(controls_height(false, false, Some(panel)), bar + panel + 8.);
        assert_eq!(
            controls_height(true, false, Some(panel)),
            with_issue + panel + 8.
        );
        assert_eq!(controls_height(false, true, None), bar + 48.);
        assert_eq!(controls_height(true, true, None), with_issue + 48.);
        assert_eq!(
            controls_height(true, true, Some(panel)),
            with_issue + 48. + panel + 8.
        );
    }

    #[test]
    fn the_settings_panel_fits_its_rows_and_scrolls_past_the_cap() {
        let cap = SETTINGS_PANEL_MAX_HEIGHT;
        let empty = settings_panel_height(0, 0, cap, true);
        assert_eq!(
            empty - settings_panel_height(0, 0, cap, false),
            SETTINGS_ROW_HEIGHT + 1. + 2. * SETTINGS_DIVIDER_MARGIN
        );
        assert_eq!(empty, 30. + 2. * (9. + 26.) + 10.);
        assert_eq!(settings_panel_height(2, 1, cap, true), empty + 3. * 30.);
        assert_eq!(settings_panel_height(40, 40, cap, true), 360.);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_bar_never_grows_past_the_room_below_it() {
        for issue in [false, true] {
            for draw_tools in [false, true] {
                for room in [0., 16., 48., 60., 75., 76., 120., 400.] {
                    let (closed_issue, closed_draw) = separate_rows(issue, draw_tools, false, room);
                    assert_eq!(closed_issue, issue);
                    assert!(
                        controls_height(closed_issue, closed_draw, None)
                            <= crate::app_windows::CONTROLS_HEIGHT + room
                    );
                    let (issue, draw_tools) = separate_rows(issue, draw_tools, true, room);
                    let cap = settings_panel_cap(issue, draw_tools, room);
                    assert!(cap >= 2. * SETTINGS_ROW_HEIGHT);
                    let panel = settings_panel_height(40, 40, cap, true);
                    let grown = controls_height(issue, draw_tools, Some(panel))
                        .max(crate::app_windows::CONTROLS_HEIGHT)
                        - crate::app_windows::CONTROLS_HEIGHT;
                    assert!(
                        grown <= room,
                        "issue {issue}, drawing {draw_tools}, room {room}: grew {grown}"
                    );
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tight_settings_keep_stop_in_place_when_a_warning_appears() {
        let room = 16.;
        for drawing in [false, true] {
            assert_eq!(separate_rows(false, drawing, true, room), (false, false));
            assert_eq!(separate_rows(true, drawing, true, room), (false, false));
            assert_eq!(separate_rows(true, drawing, false, room), (true, false));
            assert_eq!(separate_rows(false, drawing, false, room), (false, drawing));
            assert_eq!(separate_rows(true, drawing, true, 400.), (true, drawing));
        }
    }

    #[test]
    fn the_timer_wakes_once_per_displayed_second() {
        assert_eq!(
            until_next_second(Duration::from_millis(3_250)),
            Duration::from_millis(750)
        );
        assert_eq!(
            until_next_second(Duration::from_millis(3_995)),
            Duration::from_millis(20)
        );
        assert_eq!(until_next_second(Duration::ZERO), Duration::from_secs(1));
    }

    #[test]
    fn the_timer_shows_hours_from_an_hour_on() {
        let label = |seconds| ControlsWindow::format_elapsed(Duration::from_secs_f64(seconds));
        assert_eq!(label(0.), "0:00");
        assert_eq!(label(95.7), "1:35");
        assert_eq!(label(3_599.9), "59:59");
        assert_eq!(label(3_600.), "1:00:00");
        assert_eq!(label(3_905.), "1:05:05");
    }

    #[test]
    fn a_resumed_timer_wakes_at_the_next_second_and_a_paused_one_sleeps() {
        assert_eq!(
            tick_delay(true, Duration::from_millis(3_900)),
            Some(Duration::from_millis(100))
        );
        assert_eq!(tick_delay(false, Duration::from_millis(3_900)), None);
    }
}

#[cfg(test)]
mod countdown_tests {
    use super::ControlsWindow;
    use std::time::Duration;

    #[test]
    fn countdown_rounds_up_and_elapsed_rounds_down() {
        assert_eq!(
            ControlsWindow::format_remaining(Duration::from_millis(299_950)),
            "5:00"
        );
        assert_eq!(
            ControlsWindow::format_remaining(Duration::from_millis(400)),
            "0:01"
        );
        assert_eq!(ControlsWindow::format_remaining(Duration::ZERO), "0:00");
        assert_eq!(
            ControlsWindow::format_elapsed(Duration::from_millis(299_950)),
            "4:59"
        );
    }
}
