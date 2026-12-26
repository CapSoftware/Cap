//! The fullscreen target-select overlays -- `target-select-overlay.tsx`,
//! natively.
//!
//! One transparent window per display, opened when a capture target mode is
//! armed in the main window. The overlays own the real "Start Recording" flow:
//! the display variant records the display it covers, the window variant the
//! window under the cursor, the area variant a crop drawn on top of the
//! desktop.
//!
//! Two pieces live here:
//!
//! * [`TargetSelect`], an app-scoped entity holding the armed mode and what is
//!   under the cursor. The Tauri app computes the same thing in a 50ms tokio
//!   loop and pushes it to every overlay webview as a `TargetUnderCursor`
//!   event (`src-tauri/src/target_select_overlay.rs`); here the loop runs on
//!   gpui's background executor and the overlays observe the entity.
//! * [`OverlayWindow`], the per-display view.
//!
//! Metrics are transcribed from the TSX with the Tailwind class quoted next to
//! them, the same convention `main_window.rs` uses.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    App, AppContext as _, Context, Entity, FontWeight, Global, Hsla, ImageFormat,
    InteractiveElement as _, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Render, SharedString, StatefulInteractiveElement as _,
    Styled, Window, div, img, linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px,
    rgb, svg,
};
use scap_targets::{
    DisplayId, WindowId,
    bounds::{
        LogicalBounds, LogicalPosition, LogicalSize, PhysicalBounds, PhysicalPosition, PhysicalSize,
    },
};

use crate::i18n::tr;
use crate::theme::LocaleFont as _;
use crate::{
    app_windows,
    editor_canvas::{
        GuideAxis, NormRect, SNAP_PX, SnapGuide, build_snap_targets, snap_moving_rect,
    },
    main_window::{Mode, TargetType},
    sign_in::SignIn,
    theme::Theme,
    ui::Hint,
};

#[path = "target_overlay_window_shot.rs"]
mod window_shot_picker;

mod all_in_one_hud;
#[cfg(target_os = "linux")]
mod control_strip;
mod display_icon;

#[cfg(target_os = "linux")]
pub mod recording_outline;

/// The All-In-One wash: the screen at 0.494 of its brightness, as measured
/// on the reference.
const ALL_IN_ONE_DIM: f32 = 0.506;

/// How often the cursor probe runs. The Tauri loop sleeps 50ms between
/// `Display::get_containing_cursor` / `Window::get_topmost_at_cursor` reads;
/// this one is a touch lazier because each probe walks the whole window list
/// through `CGWindowListCopyWindowInfo` and the result only drives a
/// highlight rectangle.
const POLL_INTERVAL: Duration = Duration::from_millis(80);
const WINDOW_ICON_RETRY: Duration = Duration::from_secs(1);

/// `MIN_SIZE` in the TSX -- the smallest area selection that can be recorded.
const AREA_MIN_SIZE: f32 = 150.;

/// `MIN_SCREENSHOT_SIZE` in the TSX: a screenshot area only has to be a
/// pixel, not the 150px a recording needs.
const SCREENSHOT_MIN_SIZE: f32 = 1.;

/// A screenshot selection snaps only once it is this many points each
/// way: below, a snap would change most of it.
const SCREENSHOT_SNAP_FROM: f32 = (crate::editor_canvas::SNAP_PX * 2.) as f32;

fn screenshot_selection_snaps(width: f32, height: f32) -> bool {
    width >= SCREENSHOT_SNAP_FROM && height >= SCREENSHOT_SNAP_FROM
}

fn area_min_size(mode: Mode) -> f32 {
    match mode {
        Mode::Screenshot => SCREENSHOT_MIN_SIZE,
        _ => AREA_MIN_SIZE,
    }
}

fn required_window_title_matches(required: Option<&str>, actual: Option<&str>) -> bool {
    required.is_none_or(|required| actual == Some(required))
}

fn overlay_display_is_active(
    cursor_display: Option<&DisplayId>,
    display: &DisplayId,
    only_overlay: bool,
    window_hovered: bool,
) -> bool {
    cursor_display.map_or(only_overlay || window_hovered, |cursor| cursor == display)
}

/// Whether a new mic level should repaint an overlay: only when it drew the
/// meter and the fill moves by a device pixel. The cluster's width bounds the
/// meter's.
fn overlay_meter_moved(drawn: Option<f32>, next: f32, scale: f32) -> bool {
    drawn.is_some_and(|drawn| crate::ui::moves_a_device_pixel(drawn, next, CLUSTER_WIDTH * scale))
}

fn overlay_viewport_size(viewport: (f32, f32), previous: (f32, f32)) -> (f32, f32) {
    if viewport.0.is_finite() && viewport.1.is_finite() && viewport.0 > 0. && viewport.1 > 0. {
        viewport
    } else {
        previous
    }
}

pub(crate) fn capture_scale_factor(window: &Window) -> f32 {
    #[cfg(target_os = "linux")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        if HasWindowHandle::window_handle(window).is_ok_and(|handle| {
            matches!(
                handle.as_raw(),
                RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)
            )
        }) {
            // X11 capture bounds are physical pixels, even when scap calls them logical.
            return window.scale_factor();
        }
    }
    let _ = window;
    1.
}

fn recording_devices_available(cx: &App) -> bool {
    crate::session::RecordingSession::global(cx).read(cx).phase == crate::session::Phase::Idle
        && !app_windows::clean_capture_owned(cx)
        && cx
            .global::<app_windows::AppWindows>()
            .main
            .read(cx)
            .is_ok_and(|view| !view.is_preparing_recording())
}

/// How close to an edge or corner counts as grabbing that handle: wider than
/// the TSX's 12px so a handle is easy to catch. A distance test, because the
/// hit zones are computed in one place here rather than being eight elements
/// with their own listeners.
const AREA_HANDLE_GRAB: f32 = 18.;

/// `w-104` on the controls cluster, and the height its one card comes out at
/// (`p-3` + `h-11` + `p-3`, plus `my-2.5` above and below). The TSX measures
/// its own controls element with a ResizeObserver to place it against the
/// crop; gpui has no layout read-back, so the two numbers are constants.
const CLUSTER_WIDTH: f32 = 416.;
const CLUSTER_HEIGHT: f32 = 88.;
const AREA_TOOLBAR_TOP: f32 = 48.;
const AREA_TOOLBAR_PADDING: f32 = 5.;
const AREA_TOOLBAR_BUTTON: f32 = 36.;
const AREA_TOOLBAR_INSET: f32 = AREA_TOOLBAR_PADDING + 1.;
const AREA_TOOLBAR_BOTTOM: f32 = AREA_TOOLBAR_TOP + AREA_TOOLBAR_BUTTON + 2. * AREA_TOOLBAR_INSET;
/// The system audio row under the camera and microphone (`gap-2` + `h-10.5`).
const SYSTEM_AUDIO_ROW_HEIGHT: f32 = 50.;

const DISPLAY_SCRIM: f32 = 0.66;
const WINDOW_SCRIM: f32 = 0.7;
const CAMERA_SCRIM: f32 = 0.7;
const AUDIO_SCRIM: f32 = 0.62;
const AREA_SCRIM: f32 = 0.45;
const AREA_HINT_SCRIM: f32 = 0.65;
const HIGHLIGHT_WASH: f32 = 0.12;
const PLATE_FILL: f32 = 0.56;
const PLATE_TITLE_INK: f32 = 0.98;
const PLATE_BODY_INK: f32 = 0.9;
const CAMERA_EMPTY_INK: f32 = 0.88;

fn label_plate(radius: f32) -> gpui::Div {
    div()
        .relative()
        .rounded(px(radius))
        .bg(gpui::hsla(0., 0., 0., PLATE_FILL))
        .border_1()
        .border_color(gpui::hsla(0., 0., 1., 0.14))
        .shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.4),
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: false,
        }])
}

fn plate_hover_fill() -> Hsla {
    gpui::hsla(0., 0., 0.12, 0.72)
}

fn audio_stage_fill(dark: bool) -> Hsla {
    if dark {
        gpui::hsla(0.63, 0.08, 0.09, 0.97)
    } else {
        gpui::hsla(0.63, 0.1, 0.985, 0.97)
    }
}

struct StageInk {
    title: f32,
    body: f32,
    caption: f32,
}

impl StageInk {
    fn for_theme(dark: bool) -> Self {
        if dark {
            Self {
                title: 0.96,
                body: 0.8,
                caption: 0.82,
            }
        } else {
            Self {
                title: 0.92,
                body: 0.7,
                caption: 0.72,
            }
        }
    }
}

fn label_capsule(height: f32) -> gpui::Div {
    label_plate(height / 2.).h(px(height))
}

fn plate_ink(alpha: f32) -> Hsla {
    gpui::hsla(0., 0., 1., alpha)
}

fn display_details(width: u32, height: u32, hz: f64) -> String {
    let size = format!("{width} × {height}");
    if hz.is_finite() && hz >= 1. {
        format!("{size}  ·  {hz:.0} Hz")
    } else {
        size
    }
}

fn plate_heading(title: impl IntoElement) -> gpui::Div {
    div()
        .max_w(px(CLUSTER_WIDTH))
        .px(px(12.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.))
        .text_center()
        .child(
            div()
                .max_w(px(CLUSTER_WIDTH - 24.))
                .text_size(px(20.))
                .line_height(px(26.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(plate_ink(PLATE_TITLE_INK))
                .truncate()
                .child(title),
        )
}

fn area_controls_position(crop: AreaRect, available: AreaRect, cluster_height: f32) -> (f32, f32) {
    let left = available.x + 16.;
    let right = (available.right() - CLUSTER_WIDTH - 16.).max(left);
    let bottom = (available.bottom() - cluster_height - 16.).max(available.y);
    let top = (available.y + 40.)
        .max(AREA_TOOLBAR_BOTTOM + 12.)
        .min(bottom);
    let below = crop.bottom() + 16.;
    let above = crop.y - cluster_height - 16.;
    let y = if below <= bottom {
        below
    } else if above >= top {
        above
    } else if crop.y < AREA_TOOLBAR_BOTTOM {
        crop.bottom().min(available.bottom()) - cluster_height - 72.
    } else {
        crop.y + 40.
    };
    (
        (crop.x + crop.width / 2. - CLUSTER_WIDTH / 2.).clamp(left, right),
        y.clamp(top, bottom),
    )
}

const COUNTDOWN_OPTIONS: &[(u32, fn() -> &'static str)] = &[
    (0, tr::settings::general::recording::countdown::off),
    (3, tr::settings::general::recording::countdown::seconds_3),
    (5, tr::settings::general::recording::countdown::seconds_5),
    (10, tr::settings::general::recording::countdown::seconds_10),
];

const SELECTION_HINT_CYCLE: Duration = Duration::from_millis(2800);

/// The hint redraws on a 30 fps timer rather than every display refresh: it
/// is a small illustration, but each frame repaints a full-screen overlay.
const SELECTION_HINT_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// Where the hint is in its cycle, the way gpui's repeating `Animation`
/// computes it: linear time since it first drew, wrapped to `0..1`.
fn selection_hint_progress(elapsed: Duration) -> f32 {
    (elapsed.as_secs_f32() / SELECTION_HINT_CYCLE.as_secs_f32()) % 1.
}

fn material_ease(progress: f32) -> f32 {
    let progress = progress.clamp(0., 1.);
    if progress <= 0. {
        return 0.;
    }
    if progress >= 1. {
        return 1.;
    }
    let mut low = 0.;
    let mut high = 1.;
    for _ in 0..10 {
        let t = (low + high) / 2.;
        let inverse = 1. - t;
        let x = 3. * inverse * inverse * t * 0.4 + 3. * inverse * t * t * 0.2 + t * t * t;
        if x < progress {
            low = t;
        } else {
            high = t;
        }
    }
    let t = (low + high) / 2.;
    let inverse = 1. - t;
    3. * inverse * t * t + t * t * t
}

fn selection_drag_progress(progress: f32) -> f32 {
    if progress <= 0.5 {
        material_ease(progress * 2.)
    } else {
        1. - material_ease((progress - 0.5) * 2.)
    }
}

fn norm_area_rect(rect: AreaRect, display_size: (f32, f32)) -> NormRect {
    let width = f64::from(display_size.0.max(1.));
    let height = f64::from(display_size.1.max(1.));
    NormRect {
        x: f64::from(rect.x) / width,
        y: f64::from(rect.y) / height,
        w: f64::from(rect.width) / width,
        h: f64::from(rect.height) / height,
    }
}

fn snap_area_rect(
    rect: AreaRect,
    display_size: (f32, f32),
    others: &[NormRect],
) -> (AreaRect, Vec<SnapGuide>) {
    let rect = rect.clamped(display_size);
    let targets = build_snap_targets(others, None);
    let normalized = norm_area_rect(rect, display_size);
    let (dx, dy, guides) = snap_moving_rect(
        normalized,
        &targets,
        SNAP_PX / f64::from(display_size.0.max(1.)),
        SNAP_PX / f64::from(display_size.1.max(1.)),
    );
    (
        AreaRect {
            x: rect.x + (dx * f64::from(display_size.0)) as f32,
            y: rect.y + (dy * f64::from(display_size.1)) as f32,
            ..rect
        }
        .clamped(display_size),
        guides,
    )
}

fn snap_area_point(
    point: (f32, f32),
    display_size: (f32, f32),
    others: &[NormRect],
) -> ((f32, f32), Vec<SnapGuide>) {
    let rect = AreaRect {
        x: point.0,
        y: point.1,
        width: 0.,
        height: 0.,
    };
    let (snapped, guides) = snap_area_rect(rect, display_size, others);
    ((snapped.x, snapped.y), guides)
}

/// Snap the edges a resize handle moves: only the axes it drags snap, so an
/// edge handle never nudges the other axis.
fn snap_resize_point(
    point: (f32, f32),
    display_size: (f32, f32),
    others: &[NormRect],
    horizontal: bool,
    vertical: bool,
) -> ((f32, f32), Vec<SnapGuide>) {
    let ((x, y), guides) = snap_area_point(point, display_size, others);
    let guides = guides
        .into_iter()
        .filter(|guide| match guide.axis {
            GuideAxis::V => horizontal,
            GuideAxis::H => vertical,
        })
        .collect();
    (
        (
            if horizontal { x } else { point.0 },
            if vertical { y } else { point.1 },
        ),
        guides,
    )
}

/// The smallest window an area snaps to: anything smaller is a palette or a
/// badge, and its edges would only get in the way.
const AREA_SNAP_WINDOW_MIN: f32 = 48.;

fn area_snap_rects(
    work_area: AreaRect,
    windows: &[AreaRect],
    display_size: (f32, f32),
) -> Vec<NormRect> {
    let whole = |rect: &AreaRect| {
        rect.x.abs() < 1.
            && rect.y.abs() < 1.
            && (rect.width - display_size.0).abs() < 1.
            && (rect.height - display_size.1).abs() < 1.
    };
    std::iter::once(work_area)
        .chain(windows.iter().copied())
        .filter_map(|rect| rect.intersected(display_size))
        .filter(|rect| {
            rect.width >= AREA_SNAP_WINDOW_MIN
                && rect.height >= AREA_SNAP_WINDOW_MIN
                && !whole(rect)
        })
        .map(|rect| norm_area_rect(rect, display_size))
        .collect()
}

#[cfg(debug_assertions)]
#[derive(Clone, Copy)]
pub(crate) enum ProbeDrag {
    Press,
    Move,
    Release,
}

#[cfg(debug_assertions)]
pub(crate) mod probe_frames {
    use std::sync::Mutex;
    use std::time::Instant;

    use scap_targets::DisplayId;

    /// Only the dragged display's overlay counts: another display repainting
    /// for the mic meter would add frames it did not draw.
    static FRAMES: Mutex<Option<(DisplayId, Vec<Instant>)>> = Mutex::new(None);

    pub(crate) fn rendered(display: &DisplayId) {
        if let Ok(mut frames) = FRAMES.lock()
            && let Some((measured, frames)) = frames.as_mut()
            && measured == display
        {
            frames.push(Instant::now());
        }
    }

    pub(crate) fn begin(display: DisplayId) {
        if let Ok(mut frames) = FRAMES.lock() {
            *frames = Some((display, Vec::with_capacity(4096)));
        }
    }

    pub(crate) fn end() -> Vec<Instant> {
        FRAMES
            .lock()
            .ok()
            .and_then(|mut frames| frames.take())
            .map(|(_, frames)| frames)
            .unwrap_or_default()
    }
}

/// Shift turns snapping off as it did in 0.6.0, alongside this app's ⌘
/// (Ctrl elsewhere).
fn snap_off(modifiers: &gpui::Modifiers) -> bool {
    modifiers.shift
        || if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        }
}

fn render_thirds(crop: AreaRect) -> impl IntoElement {
    let line = gpui::hsla(0., 0., 1., 0.28);
    let mut grid = div()
        .absolute()
        .left(px(crop.x))
        .top(px(crop.y))
        .w(px(crop.width))
        .h(px(crop.height));
    for third in [1. / 3., 2. / 3.] {
        grid = grid
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px((crop.width * third).round()))
                    .w(px(1.))
                    .h_full()
                    .bg(line),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px((crop.height * third).round()))
                    .h(px(1.))
                    .w_full()
                    .bg(line),
            );
    }
    grid
}

/// The window under the cursor, as the overlays need it.
#[derive(Clone, Debug, PartialEq)]
pub struct HoveredWindow {
    pub id: WindowId,
    pub app_name: String,
    pub display_id: DisplayId,
    /// Bounds relative to the display's top-left in capture coordinates;
    /// X11 overlays convert these physical pixels to logical points. Carried as our own
    /// rect rather than `LogicalBounds` so the poll can compare frames for
    /// equality (`scap_targets`' bounds are not `PartialEq`).
    pub bounds: AreaRect,
}

impl HoveredWindow {
    pub fn from_window(window: &scap_targets::Window) -> Option<Self> {
        let bounds = window.display_relative_logical_bounds()?;
        Some(Self {
            id: window.id(),
            app_name: window.owner_name()?,
            display_id: window.display()?.id(),
            bounds: AreaRect {
                x: bounds.position().x() as f32,
                y: bounds.position().y() as f32,
                width: bounds.size().width() as f32,
                height: bounds.size().height() as f32,
            },
        })
    }
}

fn probe_pinned_window(
    id: &WindowId,
    hovered: Option<&HoveredWindow>,
    lookup: impl FnOnce(&WindowId) -> Option<HoveredWindow>,
) -> Option<HoveredWindow> {
    // macOS probes the cursor from the same on-screen list as Window::from_id.
    // Other platforms can have different filtering rules for a cursor hit.
    if cfg!(target_os = "macos")
        && let Some(window) = hovered
        && &window.id == id
    {
        return Some(window.clone());
    }
    lookup(id)
}

fn icon_lookup_due(id: &WindowId, retry: Option<&(WindowId, Instant)>, now: Instant) -> bool {
    retry.is_none_or(|(failed, deadline)| id != failed || now >= *deadline)
}

/// App-scoped target-select state: which mode is armed, what the cursor is
/// over, and which window a click has locked onto.
pub struct TargetSelect {
    /// `None` when no overlays are up.
    pub mode: Option<TargetType>,
    /// The recording mode the start cluster labels itself with.
    pub recording_mode: Mode,
    pub cursor_display: Option<DisplayId>,
    pub hovered_window: Option<HoveredWindow>,
    /// The window probe has run since the window picker was armed, so a
    /// `None` hover means "no window there" rather than "not looked yet".
    pub window_probed: bool,
    /// A window locked in by a click (or seeded from the main window's picker),
    /// which the highlight sticks to until another window is clicked.
    pub pinned_window: Option<HoveredWindow>,
    microphone_fill: f32,
    /// App icons by window id, fetched once per window.
    icons: HashMap<String, Arc<gpui::Image>>,
    /// Windows the picker moved or resized, keyed by id, with where they
    /// were: dismissing the picker puts them back, starting a recording
    /// keeps them where the user shaped them.
    arranged: HashMap<String, ArrangedWindow>,
    /// Focus, shared by every display's overlay because the recording reads
    /// the one setting it mirrors.
    pub focus_window: bool,
    pub focus_center: bool,
    pub desktop_monitors: Vec<DesktopMonitorRect>,
    pub desktop_area: Option<SharedDesktopArea>,
    area_ratio: Option<(u32, u32)>,
    _poll: Option<gpui::Task<()>>,
}

/// A window the picker moved, as the picker found it.
#[derive(Clone)]
pub struct ArrangedWindow {
    pub window: HoveredWindow,
    /// Set when its bounds alone cannot put it back (a maximized window).
    pub placement: Option<crate::foreign_window::Placement>,
}

enum Arrangement {
    Frame(AreaRect),
    PutBack(ArrangedWindow),
}

/// Whether macOS raised its "allow Cap to control this app" prompt for a
/// refused move; if so, waits (up to two minutes) for the user to answer.
async fn wait_for_app_control_prompt(cx: &mut gpui::AsyncApp) -> bool {
    let poll = |cx: &mut gpui::AsyncApp| {
        cx.background_executor()
            .spawn(async { crate::platform::app_control_prompt_visible() })
    };
    let mut seen = false;
    for _ in 0..8 {
        if poll(cx).await {
            seen = true;
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
    }
    if !seen {
        return false;
    }
    cx.update(|cx| app_windows::lower_target_overlays(true, cx));
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline && poll(cx).await {
        cx.background_executor()
            .timer(Duration::from_millis(250))
            .await;
    }
    true
}

/// A user-asked resize that macOS 27.3 refused although Cap holds the
/// Override grant: the app just isn't one Cap may control yet.
fn resize_needs_app_choice(arrangement: &Arrangement) -> bool {
    cfg!(target_os = "macos")
        && matches!(arrangement, Arrangement::Frame(_))
        && crate::permissions::grants_are_settings_only()
        && crate::foreign_window::can_arrange()
}

/// Focus records a window by itself, which macOS, Windows and X11 capture.
/// On Wayland the switch stays hidden: no app may move another app's window
/// (`foreign_window::can_arrange`).
const FOCUS_SUPPORTED: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));

fn saved_focus() -> bool {
    FOCUS_SUPPORTED
        && crate::store::GeneralSettings::load().window_capture_style
            == crate::store::WindowCaptureStyle::FocusedWindow
}

struct TargetSelectGlobal(Entity<TargetSelect>);
impl Global for TargetSelectGlobal {}

impl TargetSelect {
    pub fn init(cx: &mut App) -> Entity<Self> {
        let select = cx.new(|_| Self {
            mode: None,
            recording_mode: Mode::Instant,
            cursor_display: None,
            hovered_window: None,
            window_probed: false,
            pinned_window: None,
            microphone_fill: 0.,
            icons: HashMap::new(),
            arranged: HashMap::new(),
            focus_window: saved_focus(),
            focus_center: crate::store::GeneralSettings::load().focus_center,
            desktop_monitors: Vec::new(),
            desktop_area: None,
            area_ratio: None,
            _poll: None,
        });
        cx.set_global(TargetSelectGlobal(select.clone()));
        #[cfg(target_os = "macos")]
        cx.background_executor()
            .spawn(async { import_legacy_area_selection() })
            .detach();
        select
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<TargetSelectGlobal>().0.clone()
    }

    /// Arm (or disarm) a target mode. Starts and stops the cursor probe.
    pub fn arm(
        &mut self,
        mode: Option<TargetType>,
        recording_mode: Mode,
        pinned_window: Option<HoveredWindow>,
        cx: &mut Context<Self>,
    ) {
        self.recording_mode = recording_mode;
        self.pinned_window = pinned_window;
        if self.mode.is_none() && mode.is_some() {
            // Left over from a picker that closed some way that neither put
            // them back nor recorded them.
            crate::foreign_window::put_back_all(self.take_arranged(), cx.background_executor());
            self.focus_window = saved_focus();
            self.focus_center = crate::store::GeneralSettings::load().focus_center;
            #[cfg(target_os = "macos")]
            import_legacy_area_selection();
            self.area_ratio = stored_area_ratio();
        }
        if self.mode == mode {
            cx.notify();
            return;
        }
        self.mode = mode;
        self.hovered_window = None;
        if mode.is_some()
            || !self
                .desktop_area
                .as_ref()
                .is_some_and(|area| area.recording)
        {
            self.desktop_area = None;
        }
        self.window_probed = false;
        if mode.is_some() {
            self.start_polling(cx);
        } else {
            self._poll = None;
            self.cursor_display = None;
        }
        cx.notify();
    }

    pub fn set_desktop_monitors(&mut self, monitors: Vec<DesktopMonitorRect>) {
        self.desktop_monitors = monitors;
    }

    pub fn set_desktop_area(&mut self, area: Option<SharedDesktopArea>, cx: &mut Context<Self>) {
        if self.desktop_area != area {
            self.desktop_area = area;
            cx.notify();
        }
    }

    pub fn clear_desktop_area(&mut self) {
        self.desktop_area = None;
    }

    pub fn desktop_area_target(&self, min_size: f32) -> Option<ScreenCaptureTarget> {
        let area = self.desktop_area.as_ref()?;
        if area.screens.len() < 2 {
            return None;
        }
        let min_valid = area.recording || area.bounds.is_valid_for(min_size);
        min_valid.then(|| ScreenCaptureTarget::DesktopArea {
            bounds: PhysicalBounds::new(
                PhysicalPosition::new(f64::from(area.bounds.x), f64::from(area.bounds.y)),
                PhysicalSize::new(f64::from(area.bounds.width), f64::from(area.bounds.height)),
            ),
            screens: area.screens.clone(),
        })
    }

    pub fn set_recording_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.recording_mode != mode {
            self.recording_mode = mode;
            cx.notify();
        }
    }

    /// The window the window-variant overlay should highlight: a locked
    /// selection wins over what the cursor is currently over, matching
    /// `activeWindow = selectedWindow() ?? targetUnderCursor.window`.
    pub fn active_window(&self) -> Option<&HoveredWindow> {
        self.pinned_window.as_ref().or(self.hovered_window.as_ref())
    }

    pub fn icon_for(&self, id: &WindowId) -> Option<Arc<gpui::Image>> {
        self.icons.get(&id.to_string()).cloned()
    }

    /// Remember where `window` was before the picker first moves it.
    pub fn remember_arranged(&mut self, window: &HoveredWindow) {
        self.arranged
            .entry(window.id.to_string())
            .or_insert_with(|| ArrangedWindow {
                window: window.clone(),
                placement: crate::foreign_window::placement(&window.id),
            });
    }

    /// Where the picker found window `id`, if it has moved it since.
    pub fn arranged_original(&self, id: &WindowId) -> Option<&ArrangedWindow> {
        self.arranged.get(&id.to_string())
    }

    pub fn has_arranged(&self) -> bool {
        !self.arranged.is_empty()
    }

    /// Every window the picker moved, with where it was, forgetting them.
    pub fn take_arranged(&mut self) -> Vec<ArrangedWindow> {
        self.arranged.drain().map(|(_, window)| window).collect()
    }

    pub fn set_pinned(&mut self, window: HoveredWindow, cx: &mut Context<Self>) {
        if self.pinned_window.as_ref() != Some(&window) {
            self.pinned_window = Some(window);
            cx.notify();
        }
    }

    /// Lock the highlight onto whatever the cursor is over -- the TSX's
    /// click-anywhere-to-select behavior. True when that picked a new window.
    fn pin_hovered(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(hovered) = self.hovered_window.clone()
            && self.pinned_window.as_ref().map(|window| &window.id) != Some(&hovered.id)
        {
            self.pinned_window = Some(hovered);
            cx.notify();
            return true;
        }
        false
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| {
            let mut icon_retry = None;
            loop {
                // Only the window variant needs the (much more expensive)
                // window probe; the others just want to know which display the
                // cursor is on.
                let Ok((want_window, pinned)) = this.read_with(cx, |this, cx| {
                    (
                        this.mode == Some(TargetType::Window)
                            || crate::all_in_one::wants_window_hover(this.mode, cx),
                        this.pinned_window.as_ref().map(|window| window.id.clone()),
                    )
                }) else {
                    return;
                };

                let probe = cx
                    .background_executor()
                    .spawn(async move {
                        let display = scap_targets::Display::get_containing_cursor()
                            .map(|display| display.id());
                        let window = want_window
                            .then(crate::devices::topmost_foreign_window_at_cursor)
                            .flatten()
                            .as_ref()
                            .and_then(HoveredWindow::from_window);
                        let pinned = pinned.filter(|_| want_window).and_then(|id| {
                            probe_pinned_window(&id, window.as_ref(), |id| {
                                HoveredWindow::from_window(&scap_targets::Window::from_id(id)?)
                            })
                        });
                        (display, window, pinned)
                    })
                    .await;

                let Ok((icon_wanted, active, changed, microphone_changed)) =
                    this.update(cx, |this: &mut Self, cx| {
                        let (display, window, pinned) = probe;
                        let pointer_led =
                            window_shot_picker::pointer_led(this.mode, this.recording_mode);
                        let pinned_moved = pinned.as_ref().is_some_and(|pinned| {
                            this.pinned_window
                                .as_ref()
                                .is_some_and(|current| current.id == pinned.id && current != pinned)
                        });
                        if pinned_moved {
                            this.pinned_window = pinned;
                        }
                        let microphone_fill = crate::ui::MicrophoneLevel::capture_fill(cx);
                        // The mic level stays out of `changed`: only the overlays
                        // drawing the meter repaint for it, below.
                        // The first window probe is a change on its own: it lets
                        // the window picker draw the desktop's tint.
                        let first_probe = want_window && !this.window_probed;
                        let changed = pinned_moved
                            || first_probe
                            || this.cursor_display != display
                            || (!pointer_led && this.hovered_window != window);
                        let microphone_changed = this.microphone_fill != microphone_fill;
                        this.microphone_fill = microphone_fill;
                        this.cursor_display = display;
                        if !pointer_led {
                            this.hovered_window = window;
                        }
                        if want_window {
                            this.window_probed = true;
                        }
                        if changed {
                            cx.notify();
                        }

                        (
                            this.active_window()
                                .filter(|_| {
                                    !cfg!(target_os = "linux")
                                        && this.mode == Some(TargetType::Window)
                                        && this.recording_mode != Mode::Screenshot
                                })
                                .map(|window| window.id.clone())
                                .filter(|id| !this.icons.contains_key(&id.to_string())),
                            this.active_window().cloned(),
                            changed,
                            microphone_changed,
                        )
                    })
                else {
                    return;
                };
                let mut fetched_icon = false;
                if let Some(id) = icon_wanted
                    && icon_lookup_due(&id, icon_retry.as_ref(), Instant::now())
                {
                    fetched_icon = Self::fetch_icon(&id, &this, cx).await;
                    icon_retry = (!fetched_icon).then(|| (id, Instant::now() + WINDOW_ICON_RETRY));
                }

                // The overlay's camera-parking effect runs off the same signal
                // as the highlight (`target-select-overlay.tsx:518-545`), and
                // like the repaint below it has to happen with no entity borrow
                // held -- it moves a native window.
                cx.update(|cx| app_windows::sync_camera_park(active, cx));

                // Repaint the overlays explicitly: none of them is the active
                // window while the user hovers another app, and an inactive
                // window only repaints when asked (the unit-2 finding). A tick
                // that changed nothing they draw has nothing to repaint.
                if changed || fetched_icon {
                    cx.update(app_windows::refresh_target_overlays);
                } else if microphone_changed {
                    cx.update(app_windows::refresh_microphone_overlays);
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        }));
    }

    /// The hovered window's app icon, the way `get_window_icon` fetches it:
    /// `Window::app_icon()` PNG bytes, decoded by gpui's image path (`img`,
    /// not `svg` -- an app icon is full colour).
    async fn fetch_icon(
        id: &WindowId,
        this: &gpui::WeakEntity<Self>,
        cx: &mut gpui::AsyncApp,
    ) -> bool {
        let key = id.to_string();
        let lookup = id.clone();
        let bytes = cx
            .background_executor()
            .spawn(async move {
                scap_targets::Window::from_id(&lookup).and_then(|window| window.app_icon())
            })
            .await;
        let Some(bytes) = bytes else { return false };
        let image = Arc::new(gpui::Image::from_bytes(ImageFormat::Png, bytes));
        this.update(cx, |this, cx| {
            this.icons.insert(key, image);
            cx.notify();
        })
        .is_ok()
    }
}

/// The aspect ratios the area toolbar cycles through, `None` first for a free
/// selection. The 0.6.0 picker offered the same set (`COMMON_RATIOS`).
const AREA_RATIOS: [Option<(u32, u32)>; 9] = [
    None,
    Some((16, 9)),
    Some((4, 3)),
    Some((1, 1)),
    Some((9, 16)),
    Some((16, 10)),
    Some((21, 9)),
    Some((3, 2)),
    Some((2, 1)),
];

const AREA_SELECTION_STORE: &str = "gpui_area_selection";

fn stored_area_ratio() -> Option<(u32, u32)> {
    let section = crate::store::store_section(AREA_SELECTION_STORE);
    let ratio = section.get("aspectRatio")?.as_array()?;
    let [width, height] = ratio.as_slice() else {
        return None;
    };
    let ratio = (width.as_u64()? as u32, height.as_u64()? as u32);
    AREA_RATIOS.contains(&Some(ratio)).then_some(ratio)
}

fn store_area_ratio(ratio: Option<(u32, u32)>) {
    crate::store::update_store_section(AREA_SELECTION_STORE, |section| {
        section.insert(
            "aspectRatio".into(),
            ratio.map_or(serde_json::Value::Null, |(width, height)| {
                serde_json::json!([width, height])
            }),
        );
        true
    });
}

/// The display a lock belongs to. macOS can hand the same monitor a new
/// `CGDirectDisplayID` after it is reconnected or the display set changes,
/// which made a saved area look forgotten, so a lock also records the
/// display's UUID and matches on either.
#[derive(Clone, Debug, PartialEq)]
struct AreaScreen {
    id: String,
    uuid: Option<String>,
}

impl AreaScreen {
    fn of(display: &DisplayId, cx: &App) -> Self {
        #[cfg(target_os = "macos")]
        let uuid = display
            .to_string()
            .parse::<u64>()
            .ok()
            .and_then(|id| cx.find_display(gpui::DisplayId::new(id)))
            .and_then(|display| display.uuid().ok())
            .map(|uuid| uuid.to_string());
        #[cfg(not(target_os = "macos"))]
        let uuid = {
            let _ = cx;
            None
        };
        Self {
            id: display.to_string(),
            uuid,
        }
    }

    /// The UUID decides when both sides have one: macOS can hand a display's
    /// old id to another display, and only the UUID follows the panel.
    fn owns(&self, locked: &LockedArea) -> bool {
        match (locked.screen_uuid.as_deref(), self.uuid.as_deref()) {
            (Some(saved), Some(current)) => saved == current,
            _ => locked.screen_id == self.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct LockedArea {
    screen_id: String,
    screen_uuid: Option<String>,
    bounds: AreaRect,
}

fn stored_locked_area() -> Option<LockedArea> {
    let section = crate::store::store_section(AREA_SELECTION_STORE);
    if !section.get("locked")?.as_bool()? {
        return None;
    }
    let screen_id = section.get("screenId")?.as_str()?.to_string();
    let screen_uuid = section
        .get("screenUuid")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let bounds = section.get("bounds")?;
    let value = |key: &str| bounds.get(key)?.as_f64().map(|value| value as f32);
    let bounds = AreaRect {
        x: value("x")?,
        y: value("y")?,
        width: value("width")?,
        height: value("height")?,
    };
    [bounds.x, bounds.y, bounds.width, bounds.height]
        .iter()
        .all(|value| value.is_finite())
        .then_some(LockedArea {
            screen_id,
            screen_uuid,
            bounds,
        })
}

fn store_locked_area(locked: Option<(&AreaScreen, AreaRect)>) {
    crate::store::update_store_section(AREA_SELECTION_STORE, |section| {
        match locked {
            Some((screen, bounds)) => {
                section.insert("locked".into(), true.into());
                section.insert("screenId".into(), screen.id.clone().into());
                match &screen.uuid {
                    Some(uuid) => section.insert("screenUuid".into(), uuid.clone().into()),
                    None => section.remove("screenUuid"),
                };
                section.insert(
                    "bounds".into(),
                    serde_json::json!({
                        "x": bounds.x,
                        "y": bounds.y,
                        "width": bounds.width,
                        "height": bounds.height,
                    }),
                );
            }
            None => {
                section.insert("locked".into(), false.into());
            }
        }
        true
    });
}

fn locked_area_for(screen: &AreaScreen, display_size: (f32, f32), min: f32) -> Option<AreaRect> {
    let locked = stored_locked_area()?;
    screen
        .owns(&locked)
        .then(|| locked.bounds.clamped(display_size))
        .filter(|bounds| bounds.is_valid_for(min))
}

fn stored_area_snap_to_ratio() -> bool {
    crate::store::store_section(AREA_SELECTION_STORE)
        .get("snapToRatio")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

fn store_area_snap_to_ratio(enabled: bool) {
    crate::store::update_store_section(AREA_SELECTION_STORE, |section| {
        section.insert("snapToRatio".into(), enabled.into());
        true
    });
}

/// The `localStorage` key 0.6.0 kept its area preferences under
/// (`AREA_SELECTION_STORAGE_KEY` in `utils/area-selection.ts`). Same shape
/// as [`AREA_SELECTION_STORE`]: `locked`, `screenId`, `bounds` (logical
/// points on that display), `aspectRatio` and `snapToRatio`.
#[cfg(any(target_os = "macos", test))]
const LEGACY_AREA_SELECTION_KEY: &str = "target-select-area-preferences-v1";

#[cfg(any(target_os = "macos", test))]
const AREA_SELECTION_KEYS: [&str; 5] =
    ["locked", "screenId", "bounds", "aspectRatio", "snapToRatio"];

/// Its own key, so an ordinary preference write before the import ran can
/// never be mistaken for one.
#[cfg(any(target_os = "macos", test))]
const LEGACY_IMPORTED: &str = "legacyImported";

/// Fill in the preferences this app has never written from what 0.6.0 left
/// behind. Keys this app already holds win.
#[cfg(any(target_os = "macos", test))]
fn merge_legacy_area_selection(
    section: &mut serde_json::Map<String, serde_json::Value>,
    legacy: Option<&serde_json::Value>,
) -> bool {
    if section
        .get(LEGACY_IMPORTED)
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        return false;
    }
    if let Some(legacy) = legacy.and_then(serde_json::Value::as_object) {
        for key in AREA_SELECTION_KEYS {
            if section.contains_key(key) {
                continue;
            }
            match (key, legacy.get(key)) {
                (_, None | Some(serde_json::Value::Null)) => {}
                ("snapToRatio" | "locked", Some(value)) if !value.is_boolean() => {}
                (_, Some(value)) => {
                    section.insert(key.into(), value.clone());
                }
            }
        }
    }
    section.insert(LEGACY_IMPORTED.into(), true.into());
    true
}

/// A WebKit `localStorage` value: UTF-16LE text, read out of SQLite as hex.
#[cfg(any(target_os = "macos", test))]
fn decode_webkit_storage_hex(hex: &str) -> Option<String> {
    let hex = hex.trim();
    if hex.is_empty() || hex.len() % 4 != 0 {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let units = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect::<Vec<_>>();
    String::from_utf16(&units).ok()
}

/// 0.6.0's area preferences, from the Tauri webview's `localStorage`
/// databases (`~/Library/WebKit/so.cap.desktop/WebsiteData`), newest first.
/// `Err` when a database could not be read, so the import is tried again on
/// the next launch rather than recorded as done.
#[cfg(target_os = "macos")]
fn legacy_area_selection() -> Result<Option<serde_json::Value>, ()> {
    let Some(home) = std::env::var_os("HOME") else {
        return Ok(None);
    };
    legacy_area_selection_in(
        &std::path::Path::new(&home).join("Library/WebKit/so.cap.desktop/WebsiteData"),
    )
}

#[cfg(target_os = "macos")]
fn legacy_area_selection_in(root: &std::path::Path) -> Result<Option<serde_json::Value>, ()> {
    let mut databases = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < 4 {
                pending.push((path, depth + 1));
            } else if kind.is_file()
                && path.file_name().is_some_and(|name| {
                    name == "localstorage.sqlite3"
                        || name.to_string_lossy().ends_with(".localstorage")
                })
            {
                let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
                databases.push((modified, path));
            }
        }
    }
    databases.sort_by(|a, b| b.0.cmp(&a.0));
    let mut unreadable = false;
    for (_, path) in databases {
        let output = std::process::Command::new("/usr/bin/sqlite3")
            .arg("-readonly")
            .arg("-cmd")
            .arg(".timeout 500")
            .arg(&path)
            .arg(format!(
                "SELECT hex(value) FROM ItemTable WHERE key = '{LEGACY_AREA_SELECTION_KEY}'"
            ))
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let output = match output {
            Ok(output) if output.status.success() => output,
            _ => {
                unreadable = true;
                continue;
            }
        };
        let hex = String::from_utf8_lossy(&output.stdout);
        if let Some(value) =
            decode_webkit_storage_hex(&hex).and_then(|text| serde_json::from_str(&text).ok())
        {
            return Ok(Some(value));
        }
    }
    if unreadable { Err(()) } else { Ok(None) }
}

/// Brings a 0.6.0 user's locked area, ratio and snap setting across once.
/// 0.6.1 to 0.6.3 never read them, so a locked area looked forgotten. The
/// startup task and the first picker both come through here, and the picker
/// waits for an import already under way so it opens with the result.
#[cfg(target_os = "macos")]
fn import_legacy_area_selection() {
    static IMPORT: std::sync::Once = std::sync::Once::new();
    IMPORT.call_once(|| {
        if crate::store::store_section(AREA_SELECTION_STORE)
            .get(LEGACY_IMPORTED)
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            return;
        }
        let Ok(legacy) = legacy_area_selection() else {
            tracing::warn!("0.6.0 area preferences could not be read; trying again next launch");
            return;
        };
        crate::store::update_store_section(AREA_SELECTION_STORE, |section| {
            merge_legacy_area_selection(section, legacy.as_ref())
        });
    });
}

/// Within this many points a free draw is too small to snap, as in 0.6.0's
/// `boundsTooSmall`.
const RATIO_SNAP_MIN: f32 = 30.;

/// 0.6.0's snap to ratios: a free draw or corner resize within 1% of a
/// common ratio lands on it exactly, pivoting on the fixed corner `anchor`.
/// The height leads, as it did there, unless an edge or window snap is
/// holding the vertical edge (`held_x`), and then the width leads instead so
/// that snap survives. Holding both, or a result that would leave the
/// display, does not snap.
fn snap_area_to_ratio(
    rect: AreaRect,
    anchor: (f32, f32),
    display_size: (f32, f32),
    held_x: bool,
    held_y: bool,
    pixels_per_point: f32,
) -> Option<(AreaRect, (u32, u32))> {
    if rect.width <= RATIO_SNAP_MIN || rect.height <= RATIO_SNAP_MIN || (held_x && held_y) {
        return None;
    }
    let ratio = crate::editor_crop::find_closest_ratio(
        f64::from(rect.width),
        f64::from(rect.height),
        crate::editor_crop::RATIO_SNAP_THRESHOLD,
    )?;
    let value = ratio_value(ratio);
    // At 125% or 150% whole points are not whole pixels (267 pt is 400.5 px),
    // so the ratio is kept in pixels there; 1x and 2x round points as before.
    let step = if pixels_per_point.is_finite() && pixels_per_point > 0. && pixels_per_point.fract() != 0. {
        pixels_per_point
    } else {
        1.
    };
    let whole = |points: f32| (points * step).round() / step;
    let (width, height) = if held_x {
        (whole(rect.width), whole(rect.width / value))
    } else {
        (whole(rect.height * value), whole(rect.height))
    };
    let left_of_anchor = rect.x < anchor.0;
    let above_anchor = rect.y < anchor.1;
    let snapped = AreaRect {
        x: if left_of_anchor {
            anchor.0 - width
        } else {
            anchor.0
        },
        y: if above_anchor {
            anchor.1 - height
        } else {
            anchor.1
        },
        width,
        height,
    };
    const EPSILON: f32 = 0.01;
    (snapped.x >= -EPSILON
        && snapped.y >= -EPSILON
        && snapped.right() <= display_size.0 + EPSILON
        && snapped.bottom() <= display_size.1 + EPSILON)
        .then_some((snapped, ratio))
}

const QUICK_AREA_RATIOS: [Option<(u32, u32)>; 5] = [
    None,
    Some((16, 9)),
    Some((4, 3)),
    Some((1, 1)),
    Some((9, 16)),
];

fn area_ratio_label(ratio: Option<(u32, u32)>) -> String {
    match ratio {
        Some((width, height)) => format!("{width}:{height}"),
        None => tr::overlay::area::free_ratio().to_string(),
    }
}

fn area_menu_ratios(compact: bool) -> Vec<Option<(u32, u32)>> {
    AREA_RATIOS
        .iter()
        .copied()
        .filter(|ratio| compact || !QUICK_AREA_RATIOS.contains(ratio))
        .collect()
}

// A desktop still behind the display and window controls can reveal the
// previous picker as a hard-edged rectangle through the dimmed target.
pub(crate) fn backdrop_suits(mode: Option<TargetType>) -> bool {
    match mode {
        None => false,
        Some(TargetType::Display | TargetType::Window) => !cfg!(any(windows, target_os = "macos")),
        Some(TargetType::Area | TargetType::CameraOnly | TargetType::AudioOnly) => true,
    }
}

const AREA_RESHAPE: Duration = Duration::from_millis(240);

/// What the picker's glass sits on when there is no capture of the desktop
/// beneath it: the panel fill the picker had before it had glass.
fn fallback_fill(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        Theme::with_alpha(theme.gray_2, 0.82)
    } else {
        Theme::with_alpha(theme.gray_1, 0.82)
    }
}

fn area_fill(display: (f32, f32), ratio: Option<f32>) -> AreaRect {
    let (width, height) = match ratio {
        Some(ratio) if display.0 / display.1 > ratio => (display.1 * ratio, display.1),
        Some(ratio) => (display.0, display.0 / ratio),
        None => display,
    };
    AreaRect {
        x: (display.0 - width) / 2.,
        y: (display.1 - height) / 2.,
        width,
        height,
    }
}

fn area_between(from: AreaRect, to: AreaRect, t: f32) -> AreaRect {
    let t = 1. - (1. - t.clamp(0., 1.)).powi(3);
    let mix = |a: f32, b: f32| a + (b - a) * t;
    AreaRect {
        x: mix(from.x, to.x),
        y: mix(from.y, to.y),
        width: mix(from.width, to.width),
        height: mix(from.height, to.height),
    }
}

fn ratio_value((width, height): (u32, u32)) -> f32 {
    width as f32 / height.max(1) as f32
}

/// An area at `ratio` (width over height) spanning from the fixed `anchor`
/// towards `pointer`: the longer span wins, and the area shrinks to stay on
/// the display.
fn area_from_anchor_with_ratio(
    anchor: (f32, f32),
    pointer: (f32, f32),
    ratio: f32,
    display: (f32, f32),
) -> AreaRect {
    let (dx, dy) = (pointer.0 - anchor.0, pointer.1 - anchor.1);
    let (mut width, mut height) = (dx.abs(), dy.abs());
    if width / ratio >= height {
        height = width / ratio;
    } else {
        width = height * ratio;
    }
    let room_x = if dx >= 0. {
        display.0 - anchor.0
    } else {
        anchor.0
    };
    let room_y = if dy >= 0. {
        display.1 - anchor.1
    } else {
        anchor.1
    };
    let fit = [
        1.,
        room_x / width.max(f32::EPSILON),
        room_y / height.max(f32::EPSILON),
    ]
    .into_iter()
    .fold(f32::INFINITY, f32::min)
    .max(0.);
    width *= fit;
    height *= fit;
    AreaRect {
        x: if dx >= 0. { anchor.0 } else { anchor.0 - width },
        y: if dy >= 0. {
            anchor.1
        } else {
            anchor.1 - height
        },
        width,
        height,
    }
}

/// An edge-handle resize at `ratio`: the opposite edge stays put, the dragged
/// edge follows the pointer to whichever side of it the pointer is, and the
/// other span grows around the area's centre line, shrinking to stay on the
/// display.
fn area_edge_resize_with_ratio(
    handle: AreaHandle,
    start: AreaRect,
    pointer: (f32, f32),
    ratio: f32,
    display: (f32, f32),
) -> AreaRect {
    let (center_x, center_y) = (start.x + start.width / 2., start.y + start.height / 2.);
    if handle.east() || handle.west() {
        let anchor = if handle.west() {
            start.right()
        } else {
            start.x
        };
        let before = pointer.0 < anchor;
        let room_x = if before { anchor } else { display.0 - anchor };
        let room_y = 2. * center_y.min(display.1 - center_y);
        let width = (pointer.0 - anchor)
            .abs()
            .min(room_x)
            .min(room_y * ratio)
            .max(0.);
        let height = width / ratio;
        AreaRect {
            x: if before { anchor - width } else { anchor },
            y: center_y - height / 2.,
            width,
            height,
        }
    } else {
        let anchor = if handle.north() {
            start.bottom()
        } else {
            start.y
        };
        let before = pointer.1 < anchor;
        let room_y = if before { anchor } else { display.1 - anchor };
        let room_x = 2. * center_x.min(display.0 - center_x);
        let height = (pointer.1 - anchor)
            .abs()
            .min(room_y)
            .min(room_x / ratio)
            .max(0.);
        let width = height * ratio;
        AreaRect {
            x: center_x - width / 2.,
            y: if before { anchor - height } else { anchor },
            width,
            height,
        }
    }
}

/// An existing area brought to `ratio` around its centre, keeping its width
/// unless that would not fit the display.
fn area_with_ratio(area: AreaRect, ratio: f32, display: (f32, f32)) -> AreaRect {
    let (center_x, center_y) = (area.x + area.width / 2., area.y + area.height / 2.);
    let mut width = area.width.min(display.0);
    let mut height = width / ratio;
    if height > display.1 {
        height = display.1;
        width = height * ratio;
    }
    AreaRect {
        x: center_x - width / 2.,
        y: center_y - height / 2.,
        width,
        height,
    }
    .clamped(display)
}

/// A rectangle in the overlay's own coordinate space: display-relative logical
/// points, which is also what `ScreenCaptureTarget::Area` wants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl AreaRect {
    fn right(&self) -> f32 {
        self.x + self.width
    }

    fn bottom(&self) -> f32 {
        self.y + self.height
    }

    fn is_valid_for(&self, min: f32) -> bool {
        self.width >= min && self.height >= min
    }

    fn intersected(self, display: (f32, f32)) -> Option<Self> {
        let (left, top) = (self.x.max(0.), self.y.max(0.));
        let (right, bottom) = (self.right().min(display.0), self.bottom().min(display.1));
        (right > left && bottom > top).then_some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }

    fn clamped(self, display: (f32, f32)) -> Self {
        let width = self.width.min(display.0);
        let height = self.height.min(display.1);
        Self {
            x: self.x.clamp(0., (display.0 - width).max(0.)),
            y: self.y.clamp(0., (display.1 - height).max(0.)),
            width,
            height,
        }
    }

    /// `x,y,width,height` -- the `CAP_GPUI_AUTO_AREA` harness format.
    pub fn parse(spec: &str) -> Option<Self> {
        let values: Vec<f32> = spec
            .split(',')
            .map(|part| part.trim().parse().ok())
            .collect::<Option<Vec<f32>>>()?;
        let [x, y, width, height] = values[..] else {
            return None;
        };
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }

    fn scaled(self, scale: f32) -> Self {
        Self {
            x: self.x * scale,
            y: self.y * scale,
            width: self.width * scale,
            height: self.height * scale,
        }
    }

    fn to_bounds(self) -> LogicalBounds {
        LogicalBounds::new(
            LogicalPosition::new(self.x as f64, self.y as f64),
            LogicalSize::new(self.width as f64, self.height as f64),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AreaHandle {
    North,
    South,
    East,
    West,
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
}

impl AreaHandle {
    const ALL: [Self; 8] = [
        Self::NorthWest,
        Self::North,
        Self::NorthEast,
        Self::East,
        Self::SouthEast,
        Self::South,
        Self::SouthWest,
        Self::West,
    ];

    fn north(self) -> bool {
        matches!(self, Self::North | Self::NorthWest | Self::NorthEast)
    }

    fn south(self) -> bool {
        matches!(self, Self::South | Self::SouthWest | Self::SouthEast)
    }

    fn west(self) -> bool {
        matches!(self, Self::West | Self::NorthWest | Self::SouthWest)
    }

    fn east(self) -> bool {
        matches!(self, Self::East | Self::NorthEast | Self::SouthEast)
    }

    fn is_corner(self) -> bool {
        matches!(
            self,
            Self::NorthWest | Self::NorthEast | Self::SouthWest | Self::SouthEast
        )
    }

    fn cursor(self) -> gpui::CursorStyle {
        use gpui::CursorStyle::*;
        match self {
            Self::North | Self::South => ResizeUpDown,
            Self::East | Self::West => ResizeLeftRight,
            Self::NorthWest | Self::SouthEast => ResizeUpLeftDownRight,
            Self::NorthEast | Self::SouthWest => ResizeUpRightDownLeft,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::North => "handle-n",
            Self::South => "handle-s",
            Self::East => "handle-e",
            Self::West => "handle-w",
            Self::NorthWest => "handle-nw",
            Self::NorthEast => "handle-ne",
            Self::SouthWest => "handle-sw",
            Self::SouthEast => "handle-se",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopMonitorRect {
    pub display_id: DisplayId,
    pub physical: AreaRect,
    pub logical_size: (f32, f32),
}

impl DesktopMonitorRect {
    fn scale_xy(&self) -> (f32, f32) {
        (
            self.physical.width / self.logical_size.0.max(1.),
            self.physical.height / self.logical_size.1.max(1.),
        )
    }

    fn local_pointer(&self, point: (f32, f32)) -> Option<(f32, f32)> {
        let (sx, sy) = self.scale_xy();
        self.contains_physical(point).then_some((
            (point.0 - self.physical.x) / sx,
            (point.1 - self.physical.y) / sy,
        ))
    }

    fn contains_physical(&self, point: (f32, f32)) -> bool {
        point.0 >= self.physical.x
            && point.0 < self.physical.right()
            && point.1 >= self.physical.y
            && point.1 < self.physical.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalAreaSlice {
    pub rect: AreaRect,
    pub open_left: bool,
    pub open_right: bool,
    pub open_top: bool,
    pub open_bottom: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SharedDesktopArea {
    pub bounds: AreaRect,
    pub screens: Vec<DisplayId>,
    pub controls_display: DisplayId,
    drag_pointer: Option<(f32, f32)>,
    pub recording: bool,
    pub snapped_ratio: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
enum DesktopSelectionKind {
    Empty,
    SingleMonitor {
        display_id: DisplayId,
        local_rect: AreaRect,
    },
    MultiMonitor {
        bounds: AreaRect,
        screens: Vec<DisplayId>,
    },
}

#[cfg(windows)]
pub fn windows_desktop_monitors() -> Vec<DesktopMonitorRect> {
    scap_targets::Display::list()
        .into_iter()
        .filter_map(|display| {
            let physical = display.raw_handle().physical_bounds()?;
            let logical = display.logical_size()?;
            let phys_rect = AreaRect {
                x: physical.position().x() as f32,
                y: physical.position().y() as f32,
                width: physical.size().width() as f32,
                height: physical.size().height() as f32,
            };
            let logical_size = (logical.width() as f32, logical.height() as f32);
            (phys_rect.width > 0.
                && phys_rect.height > 0.
                && logical_size.0 > 0.
                && logical_size.1 > 0.)
                .then(|| DesktopMonitorRect {
                    display_id: display.id(),
                    physical: phys_rect,
                    logical_size,
                })
        })
        .collect()
}

fn local_to_desktop_physical(point: (f32, f32), monitor: &DesktopMonitorRect) -> (f32, f32) {
    let (scale_x, scale_y) = monitor.scale_xy();
    (
        monitor.physical.x + point.0 * scale_x,
        monitor.physical.y + point.1 * scale_y,
    )
}

fn local_rect_to_desktop_physical(rect: AreaRect, monitor: &DesktopMonitorRect) -> AreaRect {
    let (scale_x, scale_y) = monitor.scale_xy();
    AreaRect {
        x: monitor.physical.x + rect.x * scale_x,
        y: monitor.physical.y + rect.y * scale_y,
        width: rect.width * scale_x,
        height: rect.height * scale_y,
    }
}

fn desktop_physical_to_local_slice(
    desktop: AreaRect,
    monitor: &DesktopMonitorRect,
) -> Option<LocalAreaSlice> {
    let left = desktop.x.max(monitor.physical.x);
    let top = desktop.y.max(monitor.physical.y);
    let right = desktop.right().min(monitor.physical.right());
    let bottom = desktop.bottom().min(monitor.physical.bottom());
    if right <= left || bottom <= top {
        return None;
    }
    let (scale_x, scale_y) = monitor.scale_xy();
    Some(LocalAreaSlice {
        rect: AreaRect {
            x: (left - monitor.physical.x) / scale_x,
            y: (top - monitor.physical.y) / scale_y,
            width: (right - left) / scale_x,
            height: (bottom - top) / scale_y,
        },
        open_left: desktop.x < monitor.physical.x - 0.5,
        open_right: desktop.right() > monitor.physical.right() + 0.5,
        open_top: desktop.y < monitor.physical.y - 0.5,
        open_bottom: desktop.bottom() > monitor.physical.bottom() + 0.5,
    })
}

fn desktop_union_bounds(monitors: &[DesktopMonitorRect]) -> Option<AreaRect> {
    let mut left = f32::INFINITY;
    let mut top = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    let mut bottom = f32::NEG_INFINITY;
    for monitor in monitors {
        left = left.min(monitor.physical.x);
        top = top.min(monitor.physical.y);
        right = right.max(monitor.physical.right());
        bottom = bottom.max(monitor.physical.bottom());
    }
    (left.is_finite() && top.is_finite() && right > left && bottom > top).then_some(AreaRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn physical_rect_overlap_area(a: AreaRect, b: AreaRect) -> f32 {
    let w = (a.right().min(b.right()) - a.x.max(b.x)).max(0.);
    let h = (a.bottom().min(b.bottom()) - a.y.max(b.y)).max(0.);
    w * h
}

fn classify_desktop_selection(
    raw_rect: AreaRect,
    monitors: &[DesktopMonitorRect],
) -> DesktopSelectionKind {
    let mut overlaps: Vec<(&DesktopMonitorRect, AreaRect)> = Vec::new();
    for monitor in monitors {
        let left = raw_rect.x.max(monitor.physical.x);
        let top = raw_rect.y.max(monitor.physical.y);
        let right = raw_rect.right().min(monitor.physical.right());
        let bottom = raw_rect.bottom().min(monitor.physical.bottom());
        if right > left && bottom > top {
            overlaps.push((
                monitor,
                AreaRect {
                    x: left,
                    y: top,
                    width: right - left,
                    height: bottom - top,
                },
            ));
        }
    }

    if overlaps.is_empty() {
        return DesktopSelectionKind::Empty;
    }

    if overlaps.len() == 1 {
        let (monitor, overlap) = overlaps[0];
        let Some(slice) = desktop_physical_to_local_slice(overlap, monitor) else {
            return DesktopSelectionKind::Empty;
        };
        return DesktopSelectionKind::SingleMonitor {
            display_id: monitor.display_id.clone(),
            local_rect: slice.rect,
        };
    }

    let phys_monitors: Vec<(DisplayId, PhysicalBounds)> = monitors
        .iter()
        .map(|m| {
            (
                m.display_id.clone(),
                PhysicalBounds::new(
                    PhysicalPosition::new(f64::from(m.physical.x), f64::from(m.physical.y)),
                    PhysicalSize::new(f64::from(m.physical.width), f64::from(m.physical.height)),
                ),
            )
        })
        .collect();
    let phys_selection = PhysicalBounds::new(
        PhysicalPosition::new(f64::from(raw_rect.x), f64::from(raw_rect.y)),
        PhysicalSize::new(f64::from(raw_rect.width), f64::from(raw_rect.height)),
    );

    if let Some(plan) = cap_recording::sources::screen_capture::resolve_desktop_area_plan(
        phys_selection,
        &phys_monitors,
    ) {
        if plan.regions.len() >= 2 {
            return DesktopSelectionKind::MultiMonitor {
                bounds: AreaRect {
                    x: plan.desktop_bounds.position().x() as f32,
                    y: plan.desktop_bounds.position().y() as f32,
                    width: plan.canvas_width as f32,
                    height: plan.canvas_height as f32,
                },
                screens: plan
                    .regions
                    .into_iter()
                    .map(|region| region.display_id)
                    .collect(),
            };
        }
        if let Some(only) = plan.regions.first()
            && let Some(monitor) = monitors.iter().find(|m| m.display_id == only.display_id)
            && let Some(slice) = desktop_physical_to_local_slice(
                AreaRect {
                    x: plan.desktop_bounds.position().x() as f32,
                    y: plan.desktop_bounds.position().y() as f32,
                    width: plan.canvas_width as f32,
                    height: plan.canvas_height as f32,
                },
                monitor,
            )
        {
            return DesktopSelectionKind::SingleMonitor {
                display_id: monitor.display_id.clone(),
                local_rect: slice.rect,
            };
        }
    }

    let (best_monitor, best_overlap) = overlaps
        .into_iter()
        .max_by(|(_, a), (_, b)| (a.width * a.height).total_cmp(&(b.width * b.height)))
        .unwrap();
    match desktop_physical_to_local_slice(best_overlap, best_monitor) {
        Some(slice) => DesktopSelectionKind::SingleMonitor {
            display_id: best_monitor.display_id.clone(),
            local_rect: slice.rect,
        },
        None => DesktopSelectionKind::Empty,
    }
}

fn desktop_area_zone_at(point: (f32, f32), bounds: AreaRect, grab_px: f32) -> Option<AreaZone> {
    let (x, y) = point;
    let near_left = (x - bounds.x).abs() <= grab_px;
    let near_right = (x - bounds.right()).abs() <= grab_px;
    let near_top = (y - bounds.y).abs() <= grab_px;
    let near_bottom = (y - bounds.bottom()).abs() <= grab_px;
    let within_x = x >= bounds.x - grab_px && x <= bounds.right() + grab_px;
    let within_y = y >= bounds.y - grab_px && y <= bounds.bottom() + grab_px;

    let handle = match (near_left, near_right, near_top, near_bottom) {
        (true, _, true, _) => Some(AreaHandle::NorthWest),
        (_, true, true, _) => Some(AreaHandle::NorthEast),
        (true, _, _, true) => Some(AreaHandle::SouthWest),
        (_, true, _, true) => Some(AreaHandle::SouthEast),
        (true, _, _, _) if within_y => Some(AreaHandle::West),
        (_, true, _, _) if within_y => Some(AreaHandle::East),
        (_, _, true, _) if within_x => Some(AreaHandle::North),
        (_, _, _, true) if within_x => Some(AreaHandle::South),
        _ => None,
    };

    if let Some(handle) = handle {
        return Some(AreaZone::Handle(handle));
    }
    (x > bounds.x && x < bounds.right() && y > bounds.y && y < bounds.bottom())
        .then_some(AreaZone::Inside)
}

fn desktop_draw_rect(
    anchor: (f32, f32),
    pointer: (f32, f32),
    ratio: Option<f32>,
    union_bounds: AreaRect,
) -> AreaRect {
    let x = pointer.0.clamp(union_bounds.x, union_bounds.right());
    let y = pointer.1.clamp(union_bounds.y, union_bounds.bottom());
    match ratio {
        Some(ratio) => {
            let shifted = area_from_anchor_with_ratio(
                (anchor.0 - union_bounds.x, anchor.1 - union_bounds.y),
                (x - union_bounds.x, y - union_bounds.y),
                ratio,
                (union_bounds.width, union_bounds.height),
            );
            AreaRect {
                x: shifted.x + union_bounds.x,
                y: shifted.y + union_bounds.y,
                width: shifted.width,
                height: shifted.height,
            }
        }
        None => AreaRect {
            x: anchor.0.min(x),
            y: anchor.1.min(y),
            width: (x - anchor.0).abs(),
            height: (y - anchor.1).abs(),
        },
    }
}

fn desktop_resize_rect(
    handle: AreaHandle,
    start: AreaRect,
    pointer: (f32, f32),
    ratio: Option<f32>,
    union_bounds: AreaRect,
) -> AreaRect {
    let x = pointer.0.clamp(union_bounds.x, union_bounds.right());
    let y = pointer.1.clamp(union_bounds.y, union_bounds.bottom());
    match ratio {
        Some(ratio) => {
            let shifted_start = AreaRect {
                x: start.x - union_bounds.x,
                y: start.y - union_bounds.y,
                width: start.width,
                height: start.height,
            };
            let shifted_ptr = (x - union_bounds.x, y - union_bounds.y);
            let shifted = if handle.east() != handle.west() && handle.north() != handle.south() {
                let anchor = (
                    if handle.west() {
                        shifted_start.right()
                    } else {
                        shifted_start.x
                    },
                    if handle.north() {
                        shifted_start.bottom()
                    } else {
                        shifted_start.y
                    },
                );
                area_from_anchor_with_ratio(
                    anchor,
                    shifted_ptr,
                    ratio,
                    (union_bounds.width, union_bounds.height),
                )
            } else {
                area_edge_resize_with_ratio(
                    handle,
                    shifted_start,
                    shifted_ptr,
                    ratio,
                    (union_bounds.width, union_bounds.height),
                )
            };
            AreaRect {
                x: shifted.x + union_bounds.x,
                y: shifted.y + union_bounds.y,
                width: shifted.width,
                height: shifted.height,
            }
        }
        None => {
            let mut left = start.x;
            let mut top = start.y;
            let mut right = start.right();
            let mut bottom = start.bottom();
            if handle.west() {
                left = x;
            }
            if handle.east() {
                right = x;
            }
            if handle.north() {
                top = y;
            }
            if handle.south() {
                bottom = y;
            }
            AreaRect {
                x: left.min(right),
                y: top.min(bottom),
                width: (right - left).abs(),
                height: (bottom - top).abs(),
            }
        }
    }
}

fn area_handle_zone(handle: AreaHandle) -> gpui::Stateful<gpui::Div> {
    let zone = div().id(handle.id()).absolute().cursor(handle.cursor());
    let reach = px(AREA_HANDLE_GRAB * 2.);

    if handle.is_corner() {
        let zone = zone.size(reach);
        let zone = if handle.west() {
            zone.left(px(-AREA_HANDLE_GRAB))
        } else {
            zone.right(px(-AREA_HANDLE_GRAB))
        };
        if handle.north() {
            zone.top(px(-AREA_HANDLE_GRAB))
        } else {
            zone.bottom(px(-AREA_HANDLE_GRAB))
        }
    } else if handle.north() || handle.south() {
        let zone = zone
            .left(px(AREA_HANDLE_GRAB))
            .right(px(AREA_HANDLE_GRAB))
            .h(reach);
        if handle.north() {
            zone.top(px(-AREA_HANDLE_GRAB))
        } else {
            zone.bottom(px(-AREA_HANDLE_GRAB))
        }
    } else {
        let zone = zone
            .top(px(AREA_HANDLE_GRAB))
            .bottom(px(AREA_HANDLE_GRAB))
            .w(reach);
        if handle.west() {
            zone.left(px(-AREA_HANDLE_GRAB))
        } else {
            zone.right(px(-AREA_HANDLE_GRAB))
        }
    }
}

fn desktop_move_rect(start: AreaRect, delta: (f32, f32), union_bounds: AreaRect) -> AreaRect {
    let width = start.width.min(union_bounds.width);
    let height = start.height.min(union_bounds.height);
    let max_x = (union_bounds.right() - width).max(union_bounds.x);
    let max_y = (union_bounds.bottom() - height).max(union_bounds.y);
    AreaRect {
        x: (start.x + delta.0).clamp(union_bounds.x, max_x),
        y: (start.y + delta.1).clamp(union_bounds.y, max_y),
        width,
        height,
    }
}

fn desktop_area_with_ratio(area: AreaRect, ratio: f32, union_bounds: AreaRect) -> AreaRect {
    let shifted = area_with_ratio(
        AreaRect {
            x: area.x - union_bounds.x,
            y: area.y - union_bounds.y,
            width: area.width,
            height: area.height,
        },
        ratio,
        (union_bounds.width, union_bounds.height),
    );
    AreaRect {
        x: shifted.x + union_bounds.x,
        y: shifted.y + union_bounds.y,
        width: shifted.width,
        height: shifted.height,
    }
}

fn choose_controls_display(
    pointer: Option<(f32, f32)>,
    bounds: AreaRect,
    screens: &[DisplayId],
    monitors: &[DesktopMonitorRect],
) -> DisplayId {
    if let Some(pointer) = pointer
        && let Some(monitor) = monitors
            .iter()
            .find(|m| screens.contains(&m.display_id) && m.contains_physical(pointer))
    {
        return monitor.display_id.clone();
    }
    monitors
        .iter()
        .filter(|m| screens.contains(&m.display_id))
        .max_by(|a, b| {
            physical_rect_overlap_area(bounds, a.physical)
                .total_cmp(&physical_rect_overlap_area(bounds, b.physical))
        })
        .map(|m| m.display_id.clone())
        .unwrap_or_else(|| screens[0].clone())
}

enum AreaDrag {
    /// Drawing a fresh selection from an anchor point.
    Draw {
        anchor: (f32, f32),
        /// The area the press replaced, for Escape to bring back.
        previous: Option<AreaRect>,
    },
    /// Dragging the whole selection.
    Move {
        grab: (f32, f32),
        start: AreaRect,
    },
    Resize {
        handle: AreaHandle,
        start: AreaRect,
    },
    DesktopDraw {
        anchor: (f32, f32),
        previous_local: Option<AreaRect>,
        previous_shared: Option<SharedDesktopArea>,
    },
    DesktopMove {
        grab: (f32, f32),
        start: AreaRect,
        previous_shared: SharedDesktopArea,
    },
    DesktopResize {
        handle: AreaHandle,
        start: AreaRect,
        previous_shared: SharedDesktopArea,
    },
}

/// One display's overlay.
/// How long the magnifier's colour readout says it was copied.
const COLOR_COPIED_SHOWN: Duration = Duration::from_millis(1200);

pub struct OverlayWindow {
    /// Redraws at the display rate while something moves: the overlay is
    /// not key until it is clicked.
    frames: crate::motion::Driver,
    theme: Theme,
    select: Entity<TargetSelect>,
    display_id: DisplayId,
    area_screen: AreaScreen,
    display_name: String,
    display_icon: display_icon::DisplayIcon,
    /// Logical size, which is this window's size and the space every
    /// coordinate here lives in.
    display_size: (f32, f32),
    physical_bounds: Option<AreaRect>,
    /// The display's top-left in global points, for a drag the pointer
    /// carries onto another display.
    display_origin: Option<(f64, f64)>,
    capture_scale: f32,
    controls_work_area: AreaRect,
    /// Where the Quick Capture bar may go: the work area, clear of X11
    /// panels too.
    hud_work_area: AreaRect,
    /// Physical pixels, for the `1920x1080 · 60FPS` line.
    physical_size: Option<(u32, u32)>,
    refresh_rate: f64,
    focus: gpui::FocusHandle,
    crop: Option<AreaRect>,
    #[cfg(target_os = "linux")]
    control_strip: control_strip::Choice,
    drag: Option<AreaDrag>,
    snap_guides: Vec<SnapGuide>,
    area_snap_to_ratio: bool,
    area_snapped: Option<(u32, u32)>,
    area_locked: bool,
    area_snap: Vec<NormRect>,
    area_windows_requested: bool,
    /// The key hint strip, for the first few Area captures.
    key_hints: bool,
    /// The colour C last copied from the magnifier, and when.
    color_copied: Option<(String, Instant)>,
    area_hover: Option<AreaZone>,
    /// The camera still has to follow the area: after a drag step (so it
    /// moves once a frame) or a restored area.
    area_camera_pending: bool,
    recording_area: bool,
    /// A screenshot is about to be taken: draw nothing. What this window last
    /// showed is what a compositor animates away when it closes.
    #[cfg(target_os = "linux")]
    emptied_for_capture: bool,
    /// The X11 shape a ring-only countdown last gave this window: the ring's
    /// centre, or `None` for nothing on screen. `None` before the first.
    #[cfg(target_os = "linux")]
    countdown_shape: Option<Option<(f32, f32)>>,
    /// The mode menu the start pill's caret drops down -- `menuModes()`
    /// popped up at the event location (`target-select-overlay.tsx:2064-2090,
    /// 2206-2210`). `Some` while it is open.
    mode_menu: Option<crate::ui::MenuState>,
    countdown_menu: Option<crate::ui::MenuState>,
    /// The recording settings popover beside the system audio switch (or
    /// the start row's cog when there is no system audio), with what it
    /// shows, while open.
    recording_options: Option<crate::recording_options::Options>,
    recording_options_cog: crate::recording_options::CogBounds,
    aspect_menu: Option<crate::ui::MenuState>,
    /// The selection drawn mid-reshape: where it started and when. `crop`
    /// already holds where it is going.
    reshape: Option<(AreaRect, Instant)>,
    /// The picked window's size and ratio menu.
    window_menu: Option<crate::ui::MenuState>,
    /// The window highlight mid-move, the way `reshape` is for an area:
    /// where it was drawn and when the window started moving.
    window_reshape: Option<(AreaRect, Instant)>,
    /// Where the window highlight was last drawn, for a move to start from.
    window_drawn: Cell<Option<AreaRect>>,
    hints: crate::ui::Hints,
    /// The desktop under this overlay, for its glass panes to read.
    backdrop: crate::ui::glass::Backdrop,
    /// When the backdrop was captured, and whether a capture is running.
    backdrop_at: Option<Instant>,
    backdrop_capturing: bool,
    /// The area as the last render drew it, and when it last changed: a
    /// capture waits for the panels to stop moving.
    backdrop_crop: Option<AreaRect>,
    crop_moved_at: Option<Instant>,
    backdrop_wake_pending: bool,
    inline_camera: Option<Entity<crate::camera_window::CameraWindow>>,
    inline_camera_subscription: Option<gpui::Subscription>,
    empty_camera_state: crate::store::CameraWindowState,
    device_menu: Option<OverlayDeviceMenu>,
    /// Cached off the store so the start pill does not re-read the settings
    /// file every frame; refreshed whenever the shared sign-in reports.
    signed_in: bool,
    /// The mic fill the last render drew, `None` when it drew no meter.
    drawn_microphone_fill: Cell<Option<f32>>,
    /// When the area hint first drew since it was last hidden.
    selection_hint_started: Option<Instant>,
    selection_hint_redraw: Option<gpui::Task<()>>,
    /// Where the pointer is on this overlay and the keys held with it, for
    /// the screenshot picker's crosshair, readout and magnifier.
    pointer: Option<(f32, f32)>,
    pointer_modifiers: gpui::Modifiers,
    /// Read once when the picker opens; it does not change under it.
    capture_settings: crate::capture_overlay::CaptureSettings,
    /// The screenshot window picker's windows, front to back, and the one
    /// under the pointer. `None` until listed.
    window_stack: Option<Vec<HoveredWindow>>,
    window_stack_loaded: bool,
    window_hover: Option<HoveredWindow>,
    hud: all_in_one_hud::Hud,
    /// Bumped by every press, so a release watcher only ends its own drag.
    drag_generation: u64,
    /// Where the screenshot selection's corner was when ⇧ went down while
    /// drawing; only one axis moves from there while it is held.
    axis_lock: Option<(f32, f32)>,
    /// A ⌃-click on the window picker, which gpui reports as a secondary
    /// press, is under way.
    control_press: bool,
    _main_subscription: Option<gpui::Subscription>,
}

#[derive(Clone)]
enum OverlayDeviceChoice {
    Camera(Option<crate::devices::CameraOption>),
    /// The remembered picture when there is one, else a file picker.
    CameraPicture,
    Microphone(Option<crate::devices::MicrophoneOption>),
    Access(crate::permissions::OSPermission),
}

struct OverlayDeviceMenu {
    state: crate::ui::MenuState,
    items: Vec<crate::ui::MenuItem>,
    choices: Vec<OverlayDeviceChoice>,
    hud: Option<crate::all_in_one::HudDevice>,
}

/// `menuModes` (`target-select-overlay.tsx:2064-2090`): three check items, in
/// this order, checked on the current mode. Picking one switches the mode and
/// never starts a recording.
const MODE_MENU: [(fn() -> &'static str, Mode); 3] = [
    (tr::main::mode::header::studio, Mode::Studio),
    (tr::main::mode::header::instant, Mode::Instant),
    (tr::main::mode::header::screenshot, Mode::Screenshot),
];

fn mode_menu_items(current: Mode) -> Vec<crate::ui::MenuItem> {
    MODE_MENU
        .into_iter()
        .map(|(label, mode)| crate::ui::MenuItem::new(label(), mode == current))
        .collect()
}

/// Overlays are never the active window while the picker is up, and an
/// inactive window may not present a bare notify, so every state an overlay
/// draws asks for its repaint explicitly.
fn repaint(window: &mut Window, cx: &mut Context<OverlayWindow>) {
    cx.notify();
    window.refresh();
}

/// When an overlay that moved looks at the display list a second time.
const UNPLUG_RECHECK: Duration = Duration::from_millis(500);

impl OverlayWindow {
    pub fn new(
        display: &scap_targets::Display,
        select: Entity<TargetSelect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, false);
        cx.observe_in(&select, window, |_, _, window, cx| repaint(window, cx))
            .detach();
        // Activating an overlay (a click, or the focus hand-off when it opens)
        // lifts it to the top of its band on Windows and X11, over the camera.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                cx.spawn(async move |_, cx| app_windows::raise_camera_above_overlays(cx))
                    .detach();
            } else if cfg!(windows) && this.drag.is_some() {
                this.cancel_area_drag(cx);
            }
        })
        .detach();
        #[cfg(windows)]
        if let Some(native) = crate::platform::native_window(window) {
            match crate::platform::mouse_capture_losses(native) {
                Ok(mut losses) => cx
                    .spawn_in(window, async move |this, cx| {
                        while losses.recv().await.is_some() {
                            // GPUI releases capture before dispatching mouse-up.
                            // Observe the loss after that event can finish the drag.
                            if !crate::platform::owns_mouse_capture(native)
                                && this
                                    .update_in(cx, |this, _, cx| this.cancel_area_drag(cx))
                                    .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach(),
                Err(error) => tracing::warn!(%error, "Could not observe picker mouse capture"),
            }
        }
        // AppKit and Windows move a window off a display that was unplugged.
        // The display list can lag that move, so it is read again shortly
        // after.
        cx.observe_window_bounds(window, |_, _, cx| {
            cx.defer(app_windows::close_unplugged_overlays);
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(UNPLUG_RECHECK).await;
                cx.update(app_windows::close_unplugged_overlays);
            })
            .detach();
        })
        .detach();
        let session = crate::session::RecordingSession::global(cx);
        let mut drawn_phase = session.read(cx).phase;
        cx.observe_in(&session, window, move |_, session, window, cx| {
            let phase = session.read(cx).phase;
            if phase != drawn_phase {
                drawn_phase = phase;
                repaint(window, cx);
            }
        })
        .detach();
        let main = cx.global::<app_windows::AppWindows>().main;
        let main_subscription = main
            .update(cx, |_, _, cx| cx.entity())
            .ok()
            .map(|main| cx.observe_in(&main, window, |_, _, window, cx| repaint(window, cx)));
        let media = crate::media_access::MediaAccess::global(cx);
        media.update(cx, |access, cx| access.refresh(cx));
        cx.observe_in(&media, window, |_, _, window, cx| repaint(window, cx))
            .detach();
        cx.observe_in(
            &SignIn::global(cx),
            window,
            |this: &mut Self, _, window, cx| {
                this.signed_in = crate::store::auth_snapshot().signed_in();
                repaint(window, cx);
            },
        )
        .detach();

        let capture_scale = capture_scale_factor(window);
        let logical = display
            .logical_size()
            .map(|size| {
                (
                    size.width() as f32 / capture_scale,
                    size.height() as f32 / capture_scale,
                )
            })
            .unwrap_or((1920., 1080.));

        let display_icon = display_icon::DisplayIcon::new(*display);
        if select.read(cx).mode == Some(TargetType::Display) {
            display_icon.prepare(logical, cx);
        }
        let available = app_windows::display_work_area(Some(display), cx);
        let local = |available: Option<gpui::Bounds<gpui::Pixels>>| {
            display
                .raw_handle()
                .logical_bounds()
                .zip(available)
                .map(|(bounds, available)| AreaRect {
                    x: f32::from(available.origin.x) - bounds.position().x() as f32 / capture_scale,
                    y: f32::from(available.origin.y) - bounds.position().y() as f32 / capture_scale,
                    width: f32::from(available.size.width),
                    height: f32::from(available.size.height),
                })
                .unwrap_or(AreaRect {
                    x: 0.,
                    y: 0.,
                    width: logical.0,
                    height: logical.1,
                })
                .clamped(logical)
        };
        let controls_work_area = local(available);
        #[cfg(target_os = "linux")]
        let hud_work_area = local(available.map(|area| app_windows::x11_panel_free(area, cx)));
        #[cfg(not(target_os = "linux"))]
        let hud_work_area = controls_work_area;
        let area_screen = AreaScreen::of(&display.id(), cx);
        let display_origin = display
            .raw_handle()
            .logical_bounds()
            .map(|bounds| (bounds.position().x(), bounds.position().y()));
        let pointer = display_origin.and_then(|origin| {
            crate::capture_overlay::pointer_on_display(origin, logical, f64::from(capture_scale))
        });
        let locked_area = locked_area_for(
            &area_screen,
            logical,
            area_min_size(select.read(cx).recording_mode),
        );

        #[cfg(windows)]
        let physical_bounds = display
            .raw_handle()
            .physical_bounds()
            .map(|bounds| AreaRect {
                x: bounds.position().x() as f32,
                y: bounds.position().y() as f32,
                width: bounds.size().width() as f32,
                height: bounds.size().height() as f32,
            });
        #[cfg(not(windows))]
        let physical_bounds = None;

        let mut overlay = Self {
            frames: crate::motion::Driver::default(),
            theme,
            select,
            display_id: display.id(),
            display_icon,
            area_screen,
            display_name: display
                .name()
                .unwrap_or_else(|| tr::overlay::display_fallback(display.id())),
            display_size: logical,
            physical_bounds,
            display_origin,
            capture_scale,
            controls_work_area,
            hud_work_area,
            physical_size: display
                .physical_size()
                .map(|size| (size.width() as u32, size.height() as u32)),
            refresh_rate: display.refresh_rate(),
            focus: cx.focus_handle(),
            crop: locked_area,
            #[cfg(target_os = "linux")]
            control_strip: control_strip::Choice::Unavailable,
            drag: None,
            snap_guides: Vec::new(),
            area_snap_to_ratio: stored_area_snap_to_ratio(),
            area_snapped: None,
            area_locked: locked_area.is_some(),
            area_snap: area_snap_rects(controls_work_area, &[], logical),
            area_windows_requested: false,
            key_hints: crate::capture_overlay::key_hints_due(),
            color_copied: None,
            area_hover: None,
            area_camera_pending: locked_area.is_some(),
            recording_area: false,
            #[cfg(target_os = "linux")]
            emptied_for_capture: false,
            #[cfg(target_os = "linux")]
            countdown_shape: None,
            mode_menu: None,
            countdown_menu: None,
            recording_options: None,
            recording_options_cog: Default::default(),
            aspect_menu: None,
            reshape: None,
            window_menu: None,
            window_reshape: None,
            window_drawn: Cell::new(None),
            hints: crate::ui::Hints::default(),
            backdrop: crate::ui::glass::Backdrop::new(fallback_fill(&theme)),
            backdrop_at: None,
            backdrop_capturing: false,
            backdrop_crop: None,
            crop_moved_at: None,
            backdrop_wake_pending: false,
            inline_camera: None,
            inline_camera_subscription: None,
            empty_camera_state: crate::store::load().camera_window.unwrap_or_default(),
            device_menu: None,
            signed_in: crate::store::auth_snapshot().signed_in(),
            drawn_microphone_fill: Cell::new(None),
            selection_hint_started: None,
            selection_hint_redraw: None,
            pointer,
            pointer_modifiers: gpui::Modifiers::default(),
            capture_settings: crate::capture_overlay::CaptureSettings::load(),
            window_stack: None,
            window_stack_loaded: false,
            window_hover: None,
            hud: all_in_one_hud::Hud::default(),
            drag_generation: 0,
            axis_lock: None,
            control_press: false,
            _main_subscription: main_subscription,
        };
        overlay.seed_all_in_one(cx);
        #[cfg(target_os = "linux")]
        if overlay.select.read(cx).mode == Some(TargetType::Display) {
            Self::check_control_strip(cx);
        }
        overlay
    }

    pub fn focus_handle(&self) -> gpui::FocusHandle {
        self.focus.clone()
    }

    /// Seed an area selection without drawing one -- the harness path
    /// (`CAP_GPUI_AUTO_AREA`), since unprivileged synthetic drags are dropped.
    pub fn set_crop(&mut self, crop: AreaRect, cx: &mut Context<Self>) {
        if self.recording_area {
            return;
        }
        self.crop = Some(crop.clamped(self.display_size));
        self.area_snapped = None;
        self.sync_area_camera(cx);
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    pub fn empty_for_capture(&mut self, cx: &mut Context<Self>) {
        self.emptied_for_capture = true;
        cx.notify();
    }

    fn monitor_rect(&self) -> Option<DesktopMonitorRect> {
        let physical = self.physical_bounds?;
        (physical.width > 0.
            && physical.height > 0.
            && self.display_size.0 > 0.
            && self.display_size.1 > 0.)
            .then(|| DesktopMonitorRect {
                display_id: self.display_id.clone(),
                physical,
                logical_size: self.display_size,
            })
    }

    fn active_area_ratio(&self, cx: &App) -> Option<(u32, u32)> {
        if self.all_in_one_shown(cx) {
            self.hud.ratio
        } else {
            self.select.read(cx).area_ratio
        }
    }

    fn desktop_area_enabled(&self, cx: &App) -> bool {
        cfg!(windows)
            && !self.all_in_one_shown(cx)
            && !crate::scrolling_capture::picker_armed()
            && !crate::text_capture::is_pending()
            && self.monitor_rect().is_some()
            && self.select.read(cx).desktop_monitors.len() >= 2
    }

    fn area_drag_events(&self, cx: &Context<Self>) -> impl IntoElement {
        let on_move = cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
            if this.drag.is_none() {
                return;
            }
            if event.dragging() {
                this.pointer_modifiers = event.modifiers;
                this.area_mouse_move(event.position, snap_off(&event.modifiers), cx);
            } else {
                this.cancel_area_drag(cx);
            }
        });
        let on_up = cx.listener(|this, event: &MouseUpEvent, _window, cx| {
            if this.drag.is_none() {
                return;
            }
            if event.button == MouseButton::Left {
                this.pointer_modifiers = event.modifiers;
                this.area_mouse_up(event.position, snap_off(&event.modifiers), cx);
            } else {
                this.cancel_area_drag(cx);
            }
        });
        gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        on_move(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        on_up(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// The countdown where nothing can be see-through: this window is shaped
    /// to the ring beside the area, so the live screen stays in view around
    /// it, and to nothing on the other displays and once the ring has left.
    #[cfg(target_os = "linux")]
    fn render_ring_only(
        &mut self,
        countdown: &crate::capture_overlay::Countdown,
        window: &mut Window,
    ) -> impl IntoElement + use<> {
        let elapsed = countdown.started.elapsed();
        let center = (countdown.display == self.display_id
            && crate::capture_overlay::ring_shown(countdown.seconds, elapsed))
        .then(|| crate::capture_overlay::ring_center_beside(countdown.region, self.display_size));
        if self.countdown_shape != Some(center) {
            let disc = center.map(|center| (center, crate::capture_overlay::RING_SIZE / 2.));
            if !crate::platform::set_x11_disc_shape(window, disc) {
                tracing::debug!("the countdown window could not be shaped to its ring");
            }
            self.countdown_shape = Some(center);
        }
        div()
            .size_full()
            .relative()
            .font_family(crate::theme::UI_FONT)
            .children(center.map(|center| {
                crate::capture_overlay::countdown_ring_view(center, countdown.seconds, elapsed)
            }))
    }

    pub fn commit_area_for_recording(&mut self, cx: &mut Context<Self>) -> bool {
        let is_desktop_area = self.select.read(cx).desktop_area.is_some();
        if (!is_desktop_area && self.select.read(cx).mode != Some(TargetType::Area))
            || self.target(cx).is_none()
        {
            return false;
        }
        if is_desktop_area {
            self.select.update(cx, |select, cx| {
                if let Some(area) = &mut select.desktop_area {
                    area.recording = true;
                    area.drag_pointer = None;
                }
                cx.notify();
            });
        }
        self.recording_area = true;
        self.drag = None;
        self.snap_guides.clear();
        self.mode_menu = None;
        self.countdown_menu = None;
        self.recording_options = None;
        self.device_menu = None;
        self.aspect_menu = None;
        self.reshape = None;
        cx.notify();
        true
    }

    pub fn is_recording_area(&self) -> bool {
        self.recording_area
    }

    /// The target this overlay would record, or `None` when it has nothing to
    /// record yet (no window under the cursor, no valid area drawn).
    pub fn target(&self, cx: &App) -> Option<ScreenCaptureTarget> {
        let select = self.select.read(cx);
        let min = area_min_size(select.recording_mode);
        if let Some(desktop_target) = select.desktop_area_target(min)
            && (self.recording_area || select.mode == Some(TargetType::Area))
        {
            return Some(desktop_target);
        }
        if self.recording_area {
            return self.crop.map(|crop| ScreenCaptureTarget::Area {
                screen: self.display_id.clone(),
                bounds: crop.scaled(self.capture_scale).to_bounds(),
            });
        }
        #[cfg(target_os = "linux")]
        if select.mode == Some(TargetType::Display)
            && select.recording_mode == Mode::Studio
            && self.control_strip == control_strip::Choice::Selected
        {
            return self
                .control_strip_option(cx)
                .map(|area| ScreenCaptureTarget::Area {
                    screen: self.display_id.clone(),
                    bounds: area.scaled(self.capture_scale).to_bounds(),
                });
        }
        match select.mode? {
            TargetType::Display => Some(ScreenCaptureTarget::Display {
                id: self.display_id.clone(),
            }),
            TargetType::Window => {
                select
                    .active_window()
                    .map(|window| ScreenCaptureTarget::Window {
                        id: window.id.clone(),
                    })
            }
            TargetType::Area => self.crop.filter(|crop| crop.is_valid_for(min)).map(|crop| {
                ScreenCaptureTarget::Area {
                    screen: self.display_id.clone(),
                    bounds: crop.scaled(self.capture_scale).to_bounds(),
                }
            }),
            TargetType::CameraOnly => Some(ScreenCaptureTarget::CameraOnly),
            TargetType::AudioOnly => Some(ScreenCaptureTarget::AudioOnly),
        }
    }

    /// The overlay's Start button: close every overlay, then hand the target to
    /// the main window's start path (which opens the bar, hides the main
    /// window and starts the engine).
    pub fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(cx) else {
            return;
        };
        if self.needs_sign_in(self.recording_mode(cx), cx) {
            self.signed_in = crate::store::auth_snapshot().signed_in();
            if !self.signed_in {
                self.start_sign_in(cx);
                return;
            }
        }
        if let ScreenCaptureTarget::Window { id } = &target {
            let window = scap_targets::Window::from_id(id);
            let expected_title = crate::main_window::auto_window_title();
            let actual_title = window.as_ref().and_then(scap_targets::Window::name);
            if window.is_none()
                || !required_window_title_matches(
                    expected_title.as_deref(),
                    actual_title.as_deref(),
                )
            {
                tracing::warn!(
                    window = %id,
                    expected = ?expected_title,
                    actual = ?actual_title,
                    "refusing unavailable or unexpected recording window"
                );
                cx.defer(app_windows::reject_unavailable_window);
                return;
            }
        }
        tracing::info!(target = ?target.kind_str(), "overlay start pressed");
        if self.recording_mode(cx) == Mode::Screenshot {
            // Screenshots never reach the recording actors: the target goes
            // straight to the capture path, which closes these overlays
            // itself (`startRecording`'s screenshot branch,
            // `target-select-overlay.tsx:1995`).
            self.capture_screenshot(target, window.modifiers(), cx);
            return;
        }
        // Deferred: this runs inside the overlay's own window update and the
        // orchestrator closes that very window.
        cx.defer(move |cx: &mut App| app_windows::start_recording_from_overlay(target, cx));
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.defer(app_windows::dismiss_target_overlays);
    }

    /// The mode Start records in. Audio Only is always a Studio recording,
    /// whatever the pill says.
    pub(crate) fn recording_mode(&self, cx: &App) -> Mode {
        let select = self.select.read(cx);
        if select.mode == Some(TargetType::AudioOnly) {
            Mode::Studio
        } else {
            select.recording_mode
        }
    }

    /// Instant mode uploads as it records, so it cannot start signed out
    /// (`target-select-overlay.tsx`'s "Sign In To Use"). The editor's record
    /// flow always records Studio whatever the pill says.
    fn needs_sign_in(&self, mode: Mode, cx: &App) -> bool {
        mode == Mode::Instant
            && !self.signed_in
            && crate::session::RecordingSession::global(cx)
                .read(cx)
                .editor_recording_target()
                .is_none()
    }

    /// The overlays sit above every app, browser included, so they step aside
    /// for the main window's sign-in prompt, and re-open for the same target
    /// kind once signed in.
    fn start_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.select.read(cx).mode else {
            return;
        };
        cx.defer(move |cx: &mut App| app_windows::show_instant_sign_in(kind, cx));
    }

    fn sync_appearance(&mut self, window: &Window, cx: &gpui::App) {
        self.theme.refresh(window, cx, false);
        self.backdrop.set_fallback(fallback_fill(&self.theme));
    }

    /// Keep the capture under this overlay's glass current while the overlay
    /// shows controls, and let it go when it does not. A capture is taken
    /// only when the overlay draws, so a picker left alone takes none.
    fn sync_backdrop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The scrolling picker draws no glass, and a grab hides it from
        // screen recordings while it runs.
        let select = self.select.read(cx);
        // The screenshot window picker draws only its tint: no glass.
        let screenshot_window =
            select.recording_mode == Mode::Screenshot && select.mode == Some(TargetType::Window);
        let showing = crate::overlay_backdrop::enabled()
            && !crate::scrolling_capture::picker_armed()
            && !self.recording_area
            && !screenshot_window
            && backdrop_suits(self.select.read(cx).mode)
            && self.is_active_display(window, cx);
        if !showing {
            if self.backdrop.has_image() {
                self.backdrop.set_image(None, gpui::Bounds::default());
                self.backdrop_at = None;
            }
            return;
        }
        if let Some(frozen) = self.frozen_frame(cx) {
            if !self
                .backdrop
                .image()
                .is_some_and(|image| Arc::ptr_eq(&image, &frozen))
            {
                let size = self.display_size;
                self.backdrop.lend_image(
                    frozen,
                    gpui::Bounds::new(
                        gpui::point(px(0.), px(0.)),
                        gpui::size(px(size.0), px(size.1)),
                    ),
                );
            }
            return;
        }
        // The still grabbed as the picker opened, before any capture of its
        // own: taking one hides the overlay from screen captures meanwhile.
        if !self.backdrop.has_image()
            && let Some(opening) = crate::capture_overlay::opening_backdrop(&self.display_id, cx)
        {
            let size = self.display_size;
            self.backdrop.set_image(
                Some(opening),
                gpui::Bounds::new(
                    gpui::point(px(0.), px(0.)),
                    gpui::size(px(size.0), px(size.1)),
                ),
            );
            self.backdrop_at = Some(Instant::now());
            self.backdrop_crop = self.crop;
            return;
        }
        if self.backdrop_crop != self.crop {
            self.backdrop_crop = self.crop;
            self.crop_moved_at = Some(Instant::now());
        }
        // A drawn area moves the camera into it, so a capture from before the
        // area last changed is stale however recent it is.
        let moved_since = self
            .crop_moved_at
            .zip(self.backdrop_at)
            .is_some_and(|(moved, captured)| moved > captured);
        if self.backdrop_capturing
            || (!moved_since
                && self
                    .backdrop_at
                    .is_some_and(|at| at.elapsed() < crate::overlay_backdrop::STALE_AFTER))
        {
            return;
        }
        // While the panels move with a dragged area the old capture holds:
        // retake it once they settle rather than mid-drag.
        let settling = self.backdrop.has_image()
            && self
                .crop_moved_at
                .is_some_and(|at| at.elapsed() < crate::overlay_backdrop::SETTLE);
        if settling {
            if !self.backdrop_wake_pending {
                self.backdrop_wake_pending = true;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(crate::overlay_backdrop::SETTLE)
                        .await;
                    this.update(cx, |this, cx| {
                        this.backdrop_wake_pending = false;
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            return;
        }
        self.backdrop_capturing = true;
        let native = crate::overlay_backdrop::native(window);
        let display = self.display_id.clone();
        let started = Instant::now();
        let overlay_window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let camera = cx.update(|cx| {
                cx.global::<app_windows::AppWindows>()
                    .camera
                    .and_then(|camera| {
                        camera
                            .update(cx, |_, window, _| crate::overlay_backdrop::native(window))
                            .ok()
                            .flatten()
                    })
            });
            let overlay = this.clone();
            let image = crate::overlay_backdrop::capture(
                native,
                camera.into_iter().collect(),
                display,
                move |cx| {
                    overlay
                        .read_with(cx, |overlay, _| overlay.recording_area)
                        .unwrap_or(false)
                },
                cx,
            )
            .await;
            this.update(cx, |this, cx| {
                this.backdrop_capturing = false;
                this.backdrop_at = Some(started);
                let size = this.display_size;
                let image = image.filter(|image| {
                    let pixels = image.size(0);
                    crate::overlay_backdrop::fits(
                        (pixels.width.0 as u32, pixels.height.0 as u32),
                        size,
                    )
                });
                this.backdrop.set_image(
                    image,
                    gpui::Bounds::new(
                        gpui::point(px(0.), px(0.)),
                        gpui::size(px(size.0), px(size.1)),
                    ),
                );
                cx.notify();
            })
            .ok();
            // An inactive overlay (another display's) may not present on a bare
            // notification; see `repaint`.
            cx.update_window(overlay_window, |_, window, _| window.refresh())
                .ok();
        })
        .detach();
    }

    #[cfg(debug_assertions)]
    pub(crate) fn backdrop_image(&self) -> Option<Arc<gpui::RenderImage>> {
        self.backdrop.image()
    }

    #[cfg(debug_assertions)]
    pub(crate) fn probe_drag(
        &mut self,
        step: ProbeDrag,
        point: (f32, f32),
        cx: &mut Context<Self>,
    ) -> bool {
        let position = gpui::point(px(point.0), px(point.1));
        match step {
            ProbeDrag::Press => {
                // A lock saved on this display would hold the area still.
                self.area_locked = false;
                self.area_mouse_down(position, cx);
            }
            ProbeDrag::Move => self.area_mouse_move(position, false, cx),
            ProbeDrag::Release => self.area_mouse_up(position, false, cx),
        }
        self.drag.is_some()
    }

    #[cfg(debug_assertions)]
    pub(crate) fn probe_set_crosshair(&mut self, mode: crate::capture_overlay::CrosshairMode) {
        self.capture_settings.crosshair = mode;
    }

    /// The pointer at `point` with `modifiers` held, the way a real move
    /// reports it, for the capture demo.
    #[cfg(debug_assertions)]
    pub(crate) fn probe_pointer(
        &mut self,
        point: (f32, f32),
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = gpui::point(px(point.0), px(point.1));
        self.track_pointer(position, modifiers, window, cx);
        self.area_mouse_move(position, false, cx);
        repaint(window, cx);
    }

    /// Move the drawn area `offset` points right, the way a drag would, for
    /// the picker probe's timing.
    #[cfg(debug_assertions)]
    pub(crate) fn probe_offset_area(
        &mut self,
        base: AreaRect,
        offset: f32,
        cx: &mut Context<Self>,
    ) {
        self.crop = Some(
            AreaRect {
                x: base.x + offset,
                ..base
            }
            .clamped(self.display_size),
        );
        cx.notify();
    }

    /// Retake the backdrop once a moved window has settled.
    fn retake_backdrop_soon(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            this.update(cx, |this, cx| {
                this.backdrop_at = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sync_inline_camera(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let camera = (self.select.read(cx).mode == Some(TargetType::CameraOnly))
            .then(|| app_windows::camera_preview_entity(cx))
            .flatten();
        if self.inline_camera.as_ref().map(Entity::entity_id)
            == camera.as_ref().map(Entity::entity_id)
        {
            return;
        }
        self.inline_camera_subscription = camera
            .as_ref()
            .map(|camera| cx.observe_in(camera, window, |_, _, window, cx| repaint(window, cx)));
        self.inline_camera = camera;
    }

    fn sync_area_camera(&self, cx: &mut Context<Self>) {
        if self.select.read(cx).recording_mode == Mode::Screenshot {
            return;
        }
        let select = self.select.read(cx);
        let (display, crop) = if let Some(shared) = &select.desktop_area {
            let Some((display, crop)) = select
                .desktop_monitors
                .iter()
                .filter(|monitor| shared.screens.contains(&monitor.display_id))
                .filter_map(|monitor| {
                    let slice = desktop_physical_to_local_slice(shared.bounds, monitor)?;
                    Some((&monitor.display_id, slice.rect))
                })
                .max_by(|(_, a), (_, b)| a.width.min(a.height).total_cmp(&b.width.min(b.height)))
            else {
                return;
            };
            (display.clone(), Some(crop))
        } else {
            (self.display_id.clone(), self.crop)
        };
        let epoch = app_windows::camera_picker_epoch(cx);
        cx.defer(move |cx| {
            if app_windows::camera_picker_epoch(cx) == epoch {
                app_windows::sync_camera_area(display, crop, cx);
            }
        });
    }

    pub fn microphone_level_moved(&self, window: &Window, cx: &App) -> bool {
        overlay_meter_moved(
            self.drawn_microphone_fill.get(),
            self.select.read(cx).microphone_fill,
            window.scale_factor(),
        )
    }

    /// True when the cursor is on this overlay's display -- `data-over` in the
    /// display variant, `isActiveDisplay` in the area variant.
    fn is_active_display(&self, window: &Window, cx: &App) -> bool {
        overlay_display_is_active(
            self.select.read(cx).cursor_display.as_ref(),
            &self.display_id,
            cx.global::<app_windows::AppWindows>().overlays.len() == 1,
            cfg!(target_os = "linux") && window.is_window_hovered(),
        )
    }
}

/// The pill by the pointer: the selection's size while drawing, or "OCR"
/// while Capture Text draws its area (OCR-006).
fn readout_pill(
    pointer: (f32, f32),
    drawn: Option<(f32, f32)>,
    show_coordinates: bool,
    text_capture: bool,
) -> Option<String> {
    if drawn.is_some() && text_capture {
        return Some(tr::text_capture::overlay_pill().to_string());
    }
    crate::capture_overlay::readout_label(pointer, drawn, show_coordinates)
}

impl Render for OverlayWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        probe_frames::rendered(&self.display_id);
        #[cfg(target_os = "linux")]
        if self.emptied_for_capture {
            return gpui::Empty.into_any_element();
        }
        if let Some(countdown) = crate::capture_overlay::countdown(cx) {
            // The ring retracts smoothly: one step per frame, not per tick.
            if countdown.display == self.display_id {
                window.request_animation_frame();
                self.frames.keep_moving(cx);
            }
            #[cfg(target_os = "linux")]
            if countdown.ring_only {
                return self.render_ring_only(&countdown, window).into_any_element();
            }
            return div()
                .id("overlay-countdown-root")
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.dismiss(cx);
                    }
                }))
                .size_full()
                .relative()
                .font_family(crate::theme::UI_FONT)
                .locale_font()
                .when(countdown.display != self.display_id, |root| {
                    root.bg(crate::capture_overlay::countdown_dim())
                })
                .when(countdown.display == self.display_id, |root| {
                    root.child(crate::capture_overlay::countdown_view(
                        countdown.region,
                        self.display_size,
                        countdown.seconds,
                        countdown.started.elapsed(),
                    ))
                })
                .into_any_element();
        }
        self.sync_appearance(window, cx);
        self.sync_inline_camera(window, cx);
        self.sync_backdrop(window, cx);
        let viewport = window.viewport_size();
        let display_size = overlay_viewport_size(
            (f32::from(viewport.width), f32::from(viewport.height)),
            self.display_size,
        );
        if !self.recording_area && self.display_size != display_size {
            self.display_size = display_size;
            self.crop = self.crop.map(|crop| crop.clamped(display_size));
            self.discard_area_drag(cx);
            self.snap_guides.clear();
            self.sync_area_camera(cx);
        }
        let mode = self.select.read(cx).mode;
        self.drawn_microphone_fill.set(None);
        self.hints.begin_frame();

        let root = div()
            .id("overlay-root")
            .track_focus(&self.focus)
            .key_context("TargetSelectOverlay")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                // An open recording settings popover owns the keyboard: Escape
                // closes it, and no key reaches the overlay's shortcuts (Enter
                // would otherwise start a recording behind it).
                if this.recording_options.is_some() {
                    if event.keystroke.key == "escape" {
                        this.recording_options = None;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    return;
                }
                if let Some(menu) = &mut this.countdown_menu {
                    match menu.on_key(&event.keystroke.key) {
                        crate::ui::MenuKey::Commit(index) => this.choose_countdown(index, cx),
                        crate::ui::MenuKey::Dismiss => {
                            this.countdown_menu = None;
                            this.recording_options = None;
                            cx.notify();
                        }
                        crate::ui::MenuKey::Moved => cx.notify(),
                        crate::ui::MenuKey::Ignored => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                if let Some(menu) = &mut this.window_menu {
                    match menu.on_key(&event.keystroke.key) {
                        crate::ui::MenuKey::Commit(index) => this.choose_window_size(index, cx),
                        crate::ui::MenuKey::Dismiss => {
                            this.window_menu = None;
                            cx.notify();
                        }
                        crate::ui::MenuKey::Moved => cx.notify(),
                        crate::ui::MenuKey::Ignored => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                if let Some(menu) = &mut this.aspect_menu {
                    match menu.on_key(&event.keystroke.key) {
                        crate::ui::MenuKey::Commit(index) => this.choose_aspect(index, cx),
                        crate::ui::MenuKey::Dismiss => {
                            this.aspect_menu = None;
                            cx.notify();
                        }
                        crate::ui::MenuKey::Moved => cx.notify(),
                        crate::ui::MenuKey::Ignored => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                if let Some(menu) = &mut this.device_menu {
                    match menu.state.on_key(&event.keystroke.key) {
                        crate::ui::MenuKey::Commit(index) => this.choose_device(index, cx),
                        crate::ui::MenuKey::Dismiss => {
                            this.device_menu = None;
                            cx.notify();
                        }
                        crate::ui::MenuKey::Moved => cx.notify(),
                        crate::ui::MenuKey::Ignored => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                // The Tauri app registers Escape as a *global* shortcut while
                // the overlays are up; here it is a plain key handler on the
                // overlay that has focus (see the README deviation).
                tracing::debug!(key = %event.keystroke.key, "overlay key");
                if this.mode_menu.is_none() && this.all_in_one_key(&event.keystroke, cx) {
                    cx.stop_propagation();
                    return;
                }
                // The mode menu takes its keys first, like the menus above.
                if this.mode_menu.is_none() && this.area_key(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key.as_str() == "escape" {
                    // An open mode menu takes the Escape before the
                    // overlay does -- the native menu in the Tauri app
                    // eats it the same way during menu tracking.
                    if this.mode_menu.is_some() {
                        this.mode_menu = None;
                        cx.notify();
                    } else {
                        this.dismiss(cx);
                    }
                }
            }))
            .size_full()
            .relative()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            // `body { font-weight: 500 }` (`ui-solid/src/main.css:189-192`).
            .font_weight(FontWeight::MEDIUM)
            .text_color(gpui::white())
            .children(
                self.frozen_frame(cx)
                    .or_else(|| self.still_under_gnome_picker(cx))
                    .map(crate::capture_overlay::frozen_layer),
            )
            .child(self.backdrop.layer());

        let root = if self.recording_area {
            root.child(self.render_area_variant(window, cx))
        } else {
            match mode {
                Some(TargetType::Display) => root.child(self.render_display_variant(window, cx)),
                Some(TargetType::Window) if crate::all_in_one::window_tint_held(cx) => root,
                Some(TargetType::Window) => root.child(self.render_window_variant(window, cx)),
                Some(TargetType::Area) => root.child(self.render_area_variant(window, cx)),
                Some(TargetType::CameraOnly) => root.child(self.render_camera_variant(cx)),
                Some(TargetType::AudioOnly) => root.child(self.render_audio_variant(cx)),
                None => root,
            }
        };
        // Painted after the variant so the dropdown sits above the start
        // cluster it drops from.
        // A hint gives way to any open menu, which is what it would explain.
        let menu_open = self.mode_menu.is_some()
            || self.countdown_menu.is_some()
            || self.recording_options.is_some()
            || self.aspect_menu.is_some()
            || self.window_menu.is_some()
            || self.device_menu.is_some();
        let hint = (!menu_open)
            .then(|| self.hints.render(window, &self.theme, cx.reduce_motion()))
            .flatten();
        root.children(self.render_mode_menu(cx))
            .children(self.render_countdown_menu(cx))
            .children(self.render_recording_options(cx))
            .children(self.render_aspect_menu(cx))
            .children(self.render_window_menu(cx))
            .children(self.render_device_menu(cx))
            .children(self.render_all_in_one_menu(window, cx))
            .children(hint)
            .into_any_element()
    }
}

impl OverlayWindow {
    fn render_device_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.device_menu.as_ref()?;
        let dropdown = if menu.hud.is_some() {
            self.hud_menu("aio-device-menu", menu.items.clone(), &menu.state)
        } else {
            crate::ui::Menu::plain(
                &self.theme,
                "overlay-device-menu",
                menu.items.clone(),
                &menu.state,
            )
        };
        Some(
            dropdown
                .on_select(cx.listener(|this, index: &usize, _, cx| {
                    this.choose_device(*index, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.device_menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn choose_device(&mut self, index: usize, cx: &mut Context<Self>) {
        let choice = self
            .device_menu
            .take()
            .and_then(|menu| menu.choices.get(index).cloned());
        if let Some(choice) = choice {
            self.apply_device_choice(choice, cx);
        }
        cx.notify();
    }

    fn apply_device_choice(&mut self, choice: OverlayDeviceChoice, cx: &mut Context<Self>) {
        self.device_menu = None;
        let main = cx.global::<app_windows::AppWindows>().main;
        let needs_access = match &choice {
            OverlayDeviceChoice::Camera(Some(_)) => Some(crate::permissions::OSPermission::Camera),
            OverlayDeviceChoice::Microphone(Some(_)) => {
                Some(crate::permissions::OSPermission::Microphone)
            }
            OverlayDeviceChoice::Access(permission) => Some(*permission),
            _ => None,
        };
        if let Some(permission) = needs_access {
            request_media_access(permission, cx);
        }
        cx.defer(move |cx| {
            if !recording_devices_available(cx) {
                return;
            }
            if let Err(error) = main.update(cx, |view, window, cx| match choice {
                OverlayDeviceChoice::Camera(camera) => view.set_camera_selection(camera, cx),
                OverlayDeviceChoice::CameraPicture => {
                    if view.device_changes_allowed(cx) {
                        crate::camera_picture::select_or_choose(window, cx);
                    }
                }
                OverlayDeviceChoice::Microphone(mic) => view.set_microphone_selection(mic, cx),
                OverlayDeviceChoice::Access(_) => {}
            }) {
                tracing::warn!(%error, "could not update the recording device");
            }
        });
        cx.notify();
    }

    fn open_device_menu(&mut self, camera: bool, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.open_device_menu_with(
            camera,
            None,
            |items| crate::ui::MenuState::new(position, items),
            cx,
        );
    }

    fn open_device_menu_with(
        &mut self,
        camera: bool,
        hud: Option<crate::all_in_one::HudDevice>,
        state: impl FnOnce(&[crate::ui::MenuItem]) -> crate::ui::MenuState,
        cx: &mut Context<Self>,
    ) {
        if !recording_devices_available(cx) {
            return;
        }
        let main = cx.global::<app_windows::AppWindows>().main;
        let Ok(view) = main.read(cx) else { return };
        if view.is_enumerating_devices() {
            return;
        }
        let permission = if camera {
            crate::permissions::OSPermission::Camera
        } else {
            crate::permissions::OSPermission::Microphone
        };
        let access = crate::media_access::MediaAccess::global(cx);
        let access_item = (!access.read(cx).allowed(permission)).then(|| {
            let label = match (
                camera,
                access.read(cx).status(permission)
                    == crate::permissions::OSPermissionStatus::Denied,
            ) {
                (true, true) => tr::overlay::device::camera_turn_on(),
                (true, false) => tr::overlay::device::camera_allow(),
                (false, true) => tr::overlay::device::microphone_turn_on(),
                (false, false) => tr::overlay::device::microphone_allow(),
            };
            (
                crate::ui::MenuItem::new(label, false),
                OverlayDeviceChoice::Access(permission),
            )
        });
        let (mut items, mut choices) = if camera {
            let picture = view.camera_picture_selected(cx);
            let mut items = vec![crate::ui::MenuItem::new(
                tr::main::device::no_camera(),
                view.camera_selection().is_none() && !picture,
            )];
            let mut choices = vec![OverlayDeviceChoice::Camera(None)];
            for camera in &view.device_snapshot().cameras {
                items.push(crate::ui::MenuItem::new(
                    camera.label.clone(),
                    view.camera_selection()
                        .is_some_and(|selected| selected.device_id == camera.device_id),
                ));
                choices.push(OverlayDeviceChoice::Camera(Some(camera.clone())));
            }
            items.push(crate::ui::MenuItem::new(
                if view.has_remembered_camera_picture(cx) {
                    tr::main::device::picture::label()
                } else {
                    tr::main::device::picture::choose()
                },
                picture,
            ));
            choices.push(OverlayDeviceChoice::CameraPicture);
            (items, choices)
        } else {
            let mut items = vec![crate::ui::MenuItem::new(
                tr::main::device::no_microphone(),
                view.microphone_selection().is_none(),
            )];
            let mut choices = vec![OverlayDeviceChoice::Microphone(None)];
            for mic in &view.device_snapshot().microphones {
                items.push(crate::ui::MenuItem::new(
                    mic.name.clone(),
                    view.microphone_selection()
                        .is_some_and(|selected| selected.name == mic.name),
                ));
                choices.push(OverlayDeviceChoice::Microphone(Some(mic.clone())));
            }
            (items, choices)
        };
        if let Some((item, choice)) = access_item {
            items.insert(0, item);
            choices.insert(0, choice);
        }
        self.mode_menu = None;
        self.countdown_menu = None;
        self.recording_options = None;
        self.aspect_menu = None;
        self.window_menu = None;
        self.device_menu = Some(OverlayDeviceMenu {
            state: state(&items),
            items,
            choices,
            hud,
        });
        cx.notify();
    }

    fn render_device_control(&self, camera: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let main = cx.global::<app_windows::AppWindows>().main;
        let Ok(view) = main.read(cx) else {
            return div().into_any_element();
        };
        let selected = if camera {
            if view.camera_picture_selected(cx) {
                Some(tr::main::device::picture::label().into())
            } else {
                view.camera_selection()
                    .map(|camera| crate::main_window::camera_label(&camera.label))
            }
        } else {
            view.microphone_selection().map(|mic| mic.name.clone())
        };
        let enabled = selected.is_some();
        let disabled = view.is_enumerating_devices() || !recording_devices_available(cx);
        let theme = self.theme;
        let permission = if camera {
            crate::permissions::OSPermission::Camera
        } else {
            crate::permissions::OSPermission::Microphone
        };
        let access = crate::media_access::MediaAccess::global(cx);
        let access = access.read(cx);
        let picture = camera && view.camera_picture_selected(cx);
        let blocked = enabled && !picture && !access.allowed(permission);
        let pill_label = if !blocked {
            if enabled {
                tr::main::device::pill::on()
            } else {
                tr::main::device::pill::off()
            }
        } else if access.requesting(permission) {
            tr::main::device::pill::asking()
        } else if access.status(permission) == crate::permissions::OSPermissionStatus::Denied {
            tr::main::device::pill::allow_in_settings()
        } else {
            tr::main::device::pill::allow()
        };
        div()
            .id(if camera {
                "overlay-camera"
            } else {
                "overlay-microphone"
            })
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .h(px(42.))
            .flex_1()
            .min_w_0()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.gray_5)
            .bg(theme.gray_3)
            .text_color(theme.gray_12)
            .overflow_hidden()
            .when(disabled, |row| row.opacity(0.7))
            .when(!camera && enabled && !disabled, |row| {
                let fill = self.select.read(cx).microphone_fill;
                self.drawn_microphone_fill.set(Some(fill));
                row.child(
                    crate::ui::MicrophoneLevel::snapshot(fill, theme.blue_9.into())
                        .absolute()
                        .top_0()
                        .left_0(),
                )
            })
            .child(
                svg()
                    .path(if camera {
                        "icons/camera.svg"
                    } else {
                        "icons/microphone.svg"
                    })
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(theme.gray_11),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .child(selected.unwrap_or_else(|| {
                        if camera {
                            tr::main::device::no_camera()
                        } else {
                            tr::main::device::no_microphone()
                        }
                        .into()
                    })),
            )
            .child(
                div()
                    .id(if camera {
                        "overlay-camera-toggle"
                    } else {
                        "overlay-microphone-toggle"
                    })
                    .px(px(10.))
                    .h(px(24.))
                    .min_w(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .text_size(px(11.))
                    .bg(if blocked {
                        Hsla::from(theme.amber_3)
                    } else if enabled {
                        Hsla::from(theme.blue_9)
                    } else {
                        Hsla::from(theme.gray_5)
                    })
                    .text_color(if blocked {
                        Hsla::from(theme.amber_11)
                    } else if enabled {
                        gpui::white()
                    } else {
                        Hsla::from(theme.gray_11)
                    })
                    .child(pill_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if disabled {
                            return;
                        }
                        if blocked {
                            this.apply_device_choice(OverlayDeviceChoice::Access(permission), cx);
                        } else if enabled {
                            this.apply_device_choice(
                                if camera {
                                    OverlayDeviceChoice::Camera(None)
                                } else {
                                    OverlayDeviceChoice::Microphone(None)
                                },
                                cx,
                            );
                        } else {
                            this.open_device_menu(camera, event.position(), cx);
                        }
                    })),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.open_device_menu(camera, event.position(), cx);
            }))
            .into_any_element()
    }

    /// The caret's dropdown while it is open -- `Menu.popup` in the source,
    /// rendered with the app's own menu component here (the closest thing to
    /// a native context menu this side of AppKit; check state, outside-click
    /// dismissal and Escape behave the same).
    fn render_mode_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.mode_menu.as_ref()?;
        let items = mode_menu_items(self.select.read(cx).recording_mode);
        Some(
            crate::ui::Menu::plain(&self.theme, "overlay-mode-menu", items, state)
                .on_select(cx.listener(|this, index: &usize, _window, cx| {
                    this.choose_mode(*index, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _window, cx| {
                    this.mode_menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The gear's choices: the recording countdown, or in Screenshot mode a
    /// self-timer for this screenshot (screenshots never read the countdown).
    fn countdown_menu_items(&self, cx: &App) -> Vec<crate::ui::MenuItem> {
        let current = if self.recording_mode(cx) == Mode::Screenshot {
            crate::capture_overlay::armed_timer(cx).unwrap_or(0)
        } else {
            crate::store::GeneralSettings::load()
                .recording_countdown
                .unwrap_or(0)
        };
        COUNTDOWN_OPTIONS
            .iter()
            .map(|(value, label)| crate::ui::MenuItem::new(label(), *value == current))
            .collect()
    }

    fn render_countdown_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.countdown_menu.as_ref()?;
        let items = self.countdown_menu_items(cx);
        Some(
            crate::ui::Menu::plain(&self.theme, "overlay-countdown-menu", items, state)
                .on_select(cx.listener(|this, index: &usize, _, cx| {
                    this.choose_countdown(*index, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.countdown_menu = None;
                    this.recording_options = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn choose_countdown(&mut self, index: usize, cx: &mut Context<Self>) {
        self.countdown_menu = None;
        self.recording_options = None;
        if self.recording_mode(cx) == Mode::Screenshot {
            if let Some((value, _)) = COUNTDOWN_OPTIONS.get(index) {
                crate::capture_overlay::arm_timer(Some(*value), cx);
            }
            cx.notify();
            return;
        }
        if let Some((value, _)) = COUNTDOWN_OPTIONS.get(index)
            && !crate::store::set_store_setting(
                crate::store::GENERAL_SETTINGS,
                "recordingCountdown",
                serde_json::Value::from(*value),
            )
        {
            tracing::warn!(value, "could not save the recording countdown");
        }
        cx.notify();
    }

    /// A `CheckMenuItem` action: `setOptions("mode", ..)` +
    /// `commands.setRecordingMode(..)` -- the app's single mode funnel
    /// (`app_windows::set_recording_mode` -> `MainWindow::set_mode`), which
    /// writes the shared store key, relabels every open overlay through
    /// `TargetSelect::set_recording_mode`, and refreshes the tray.
    fn choose_mode(&mut self, index: usize, cx: &mut Context<Self>) {
        self.mode_menu = None;
        if crate::session::RecordingSession::global(cx)
            .read(cx)
            .editor_recording_target()
            .is_some()
        {
            cx.notify();
            return;
        }
        if let Some((_, mode)) = MODE_MENU.get(index).copied() {
            app_windows::set_recording_mode(mode, cx);
        }
        cx.notify();
    }

    fn render_display_variant(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let over = self.is_active_display(window, cx);
        #[cfg(target_os = "linux")]
        let strip = self.control_strip_option(cx);
        #[cfg(not(target_os = "linux"))]
        let strip: Option<AreaRect> = None;
        #[cfg(target_os = "linux")]
        let crop = strip.filter(|_| self.control_strip == control_strip::Choice::Selected);
        #[cfg(not(target_os = "linux"))]
        let crop: Option<AreaRect> = None;
        let resolution = self.physical_size.map(|(width, height)| {
            #[cfg(target_os = "linux")]
            let (width, height) = crop.map_or((width, height), |area| {
                control_strip::recorded_size((width, height), self.display_size.1, area.height)
            });
            display_details(width, height, self.refresh_rate)
        });

        let display = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(gpui::hsla(0., 0., 0., DISPLAY_SCRIM)),
            )
            .when(over, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(Theme::with_alpha(
                            rgb(Theme::TARGET_HIGHLIGHT),
                            HIGHLIGHT_WASH,
                        ))
                        .border_2()
                        .when_some(crop, |view, area| {
                            view.bottom(px(self.display_size.1 - area.height))
                        })
                        .border_color(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), 0.9)),
                )
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .items_center()
                    .when_some(strip, |view, area| {
                        if area.height < 560. {
                            view.pb(px(self.display_size.1 - area.height))
                        } else {
                            view
                        }
                    })
                    .child(self.display_icon.image(self.display_size).mb(px(12.)))
                    .child(
                        plate_heading(SharedString::from(self.display_name.clone()))
                            .mb(px(14.))
                            .children(resolution.map(|resolution| {
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(plate_ink(PLATE_BODY_INK))
                                    .child(resolution)
                            })),
                    )
                    .child(self.render_controls_cluster(self.target(cx), false, cx)),
            );
        #[cfg(target_os = "linux")]
        let display = display.when_some(strip, |view, area| {
            view.child(self.render_control_strip(area, cx))
        });
        display
    }

    /// The dimmed screen with the hovered window's rectangle rimmed in blue,
    /// the app's icon, name and size stacked in it.
    ///
    /// Like the TSX, the whole variant only draws on the display the cursor is
    /// on -- the other overlays stay empty and transparent.
    fn render_window_variant(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.select.read(cx).recording_mode == Mode::Screenshot {
            return self.render_screenshot_window_variant(cx);
        }
        let select = self.select.read(cx);
        let focus = select.focus_window && crate::foreign_window::can_arrange();
        let active = select
            .active_window()
            .filter(|window| window.display_id == self.display_id)
            .cloned();
        let icon = active
            .as_ref()
            .and_then(|window| select.icon_for(&window.id));

        let Some(active) = active else {
            self.window_drawn.set(None);
            return div().size_full().into_any_element();
        };
        let target = active.bounds.scaled(1. / self.capture_scale);
        let bounds = match self.window_reshape {
            Some((from, started)) => {
                let t = started.elapsed().as_secs_f32() / AREA_RESHAPE.as_secs_f32();
                if t >= 1. {
                    self.window_reshape = None;
                    target
                } else {
                    window.request_animation_frame();
                    self.frames.keep_moving(cx);
                    area_between(from, target, t)
                }
            }
            None => target,
        };
        self.window_drawn.set(Some(bounds));

        div()
            .size_full()
            .relative()
            .bg(gpui::hsla(0., 0., 0., WINDOW_SCRIM))
            .id("window-variant")
            // Clicking anywhere locks the highlight onto whatever is under the
            // cursor, exactly as the TSX's two click handlers add up to.
            .on_click(cx.listener(|this, _, _window, cx| {
                this.window_menu = None;
                let picked = this.select.update(cx, |select, cx| select.pin_hovered(cx));
                if picked && this.select.read(cx).focus_window {
                    this.set_focus(true, cx);
                }
                // `setOriginalCameraBounds(null)` on the first click
                // (`target-select-overlay.tsx:609-617`): committing a pick
                // leaves the camera bubble parked in the picked window.
                cx.defer(app_windows::release_camera_park);
            }))
            .when(focus, |variant| {
                variant.child(crate::focus_border::ring(bounds, &self.theme))
            })
            .child(
                div()
                    .absolute()
                    .left(px(bounds.x))
                    .top(px(bounds.y))
                    .w(px(bounds.width))
                    .h(px(bounds.height))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .rounded(px(crate::focus_border::WINDOW_RADIUS))
                    .bg(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), HIGHLIGHT_WASH))
                    .border_2()
                    .border_color(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), 0.9))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .items_center()
                            // `<div class="w-24 h-24">` around the icon.
                            .children(
                                icon.map(|icon| {
                                    img(icon).size(px(96.)).mb(px(12.)).rounded(px(8.))
                                }),
                            )
                            .child(
                                plate_heading(SharedString::from(active.app_name.clone()))
                                    .mb(px(8.)),
                            )
                            .child(self.render_window_size(target, cx))
                            .children(self.render_focus_toggle(cx)),
                    )
                    .child(self.render_controls_cluster(self.target(cx), false, cx)),
            )
            .into_any_element()
    }

    /// The reference's window picker: the window under the pointer under a
    /// flat blue tint, nothing else on screen, and a click takes it.
    /// A click on the window picker takes the window under the pointer, or
    /// the display over the desktop.
    fn pick_window(&mut self, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if app_windows::uses_wayland() {
            cx.defer(crate::screenshot::take_wayland_window_screenshot);
            return;
        }
        let listed = self.window_stack_loaded && cfg!(target_os = "macos");
        let picked = if listed {
            self.window_hover.clone()
        } else {
            self.select.read(cx).hovered_window.clone()
        };
        match picked {
            Some(picked) => {
                let id = picked.id.clone();
                self.select
                    .update(cx, |select, cx| select.set_pinned(picked, cx));
                self.capture_screenshot(ScreenCaptureTarget::Window { id }, modifiers, cx);
            }
            // The desktop: the display is what it shows. Only once the
            // lookup has run; before that a click takes nothing.
            None if listed || self.select.read(cx).window_probed => {
                let id = self.display_id.clone();
                // The desktop itself is the target: wallpaper and icons,
                // none of the windows in front of it.
                if cfg!(target_os = "macos") && crate::capture_overlay::armed_timer(cx).is_none() {
                    let modifiers = crate::capture_overlay::keys_at_capture(modifiers);
                    let options = crate::capture_overlay::CaptureOptions::from_modifiers(&modifiers);
                    cx.defer(move |cx| crate::capture_overlay::capture_desktop(id, options, cx));
                    return;
                }
                self.capture_screenshot(ScreenCaptureTarget::Display { id }, modifiers, cx);
            }
            None => {}
        }
    }

    fn load_screenshot_windows(&mut self, cx: &mut Context<Self>) {
        // Listed as the picker was asked for, when that has landed.
        if !self.window_stack_loaded
            && let Some(stack) =
                crate::capture_overlay::prefetched_window_stack(&self.display_id, cx)
        {
            self.window_stack = Some(stack);
            self.window_stack_loaded = true;
            self.update_window_hover();
        }
        if self.window_stack.is_none() && !crate::capture_overlay::window_stacks_pending(cx) {
            self.window_stack = Some(Vec::new());
            let display = self.display_id.clone();
            cx.spawn(async move |this, cx| {
                let stack = cx
                    .background_executor()
                    .spawn(async move { crate::capture_overlay::window_stack(&display) })
                    .await;
                this.update(cx, |this, cx| {
                    this.window_stack = Some(stack);
                    this.window_stack_loaded = true;
                    this.update_window_hover();
                    crate::capture_overlay::entry_mark("window list ready", cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn render_screenshot_window_variant(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.load_screenshot_windows(cx);
        crate::capture_overlay::cursors::set(crate::capture_overlay::cursors::PickerCursor::Camera);
        // macOS lists the windows once; elsewhere the hover comes from the
        // picker's poll and the stack stays empty.
        let listed = self.window_stack_loaded && cfg!(target_os = "macos");
        let select = self.select.read(cx);
        let looked = listed || (!cfg!(target_os = "macos") && select.window_probed);
        let hovered = if listed {
            self.window_hover.clone()
        } else {
            select
                .hovered_window
                .as_ref()
                .or(select.pinned_window.as_ref())
                .filter(|window| window.display_id == self.display_id)
                .cloned()
        };
        self.window_drawn.set(None);
        let scale = self.capture_scale;
        let as_tuple = |window: &HoveredWindow| {
            let b = window.bounds.scaled(1. / scale);
            (b.x, b.y, b.width, b.height)
        };
        // Only what is visible of the window gets the tint: the windows in
        // front of it keep their own look, as the reference draws it.
        let stack = self.window_stack.clone().unwrap_or_default();
        crate::capture_overlay::entry_mark("first window picker frame", cx);
        let tint: Vec<(f32, f32, f32, f32)> = match &hovered {
            Some(active) => {
                let front: Vec<_> = stack
                    .iter()
                    .take_while(|window| window.id != active.id)
                    .map(as_tuple)
                    .collect();
                crate::capture_overlay::visible_parts(as_tuple(active), &front)
            }
            // Over the desktop the whole display is what a click takes.
            None if looked && self.pointer.is_some() => {
                let all: Vec<_> = stack.iter().map(as_tuple).collect();
                crate::capture_overlay::visible_parts(
                    (0., 0., self.display_size.0, self.display_size.1),
                    &all,
                )
            }
            None => Vec::new(),
        };
        if !tint.is_empty() {
            crate::capture_overlay::entry_mark("tint drawn", cx);
        }
        div()
            .id("window-variant")
            .size_full()
            .relative()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.pointer = Some((f32::from(event.position.x), f32::from(event.position.y)));
                crate::capture_overlay::cursors::set(
                    crate::capture_overlay::cursors::PickerCursor::Camera,
                );
                if this.update_window_hover() {
                    repaint(window, cx);
                }
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.pick_window(window.modifiers(), cx);
            }))
            // gpui reports a ⌃-click as a secondary click with ⌃ cleared.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &gpui::MouseDownEvent, _, _| {
                    this.control_press = crate::capture_overlay::control_click_now();
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    if std::mem::take(&mut this.control_press) {
                        this.pick_window(
                            crate::capture_overlay::with_control(window.modifiers()),
                            cx,
                        );
                    }
                }),
            )
            .children(tint.into_iter().map(|(x, y, width, height)| {
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(width))
                    .h(px(height))
                    .bg(crate::capture_overlay::window_tint())
            }))
            .into_any_element()
    }

    /// The window under the pointer from the listed stack. True when it
    /// changed.
    fn update_window_hover(&mut self) -> bool {
        let (Some(stack), Some(pointer)) = (self.window_stack.as_ref(), self.pointer) else {
            return false;
        };
        let next = crate::capture_overlay::window_at(stack, pointer, self.capture_scale).cloned();
        if next != self.window_hover {
            self.window_hover = next;
            true
        } else {
            false
        }
    }

    /// Recorded pixels per logical point of this display.
    fn pixels_per_point(&self) -> f32 {
        self.physical_size
            .map(|(width, _)| width as f32 / self.display_size.0.max(1.))
            .unwrap_or(1.)
    }

    /// The picked window's size as it will record, which opens the ratio and
    /// size menu where Cap can shape other apps' windows.
    fn render_window_size(&self, window: AreaRect, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = self.pixels_per_point();
        let mut label = format!(
            "{} × {}",
            (window.width * scale).round(),
            (window.height * scale).round()
        );
        if let Some((w, h)) = crate::window_arrange::matching_ratio(window) {
            label.push_str(&format!("  ·  {w}:{h}"));
        }
        let arrangeable = crate::foreign_window::can_arrange();
        // macOS only needs the user's OK, so the chip walks them through it.
        let needs_permission = !arrangeable && cfg!(target_os = "macos");
        let app = self
            .select
            .read(cx)
            .active_window()
            .map(|window| window.app_name.clone())
            .filter(|name| !name.is_empty());
        let hint = if arrangeable {
            Hint::new(tr::overlay::window::size_title()).body(tr::overlay::window::size_body())
        } else if needs_permission {
            Hint::new(tr::overlay::window::size_needs_permission_title())
                .body(tr::overlay::window::size_needs_permission_body())
        } else {
            Hint::new(tr::overlay::window::size_unavailable_title())
                .body(tr::overlay::window::size_unavailable_body())
        };
        let chip = label_capsule(28.).id("window-size");
        self.hinted(chip, "window-size", hint, cx)
            .mb(px(8.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(plate_ink(PLATE_TITLE_INK))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(label)
            .when(arrangeable, |chip| {
                chip.cursor_pointer()
                    .hover(|style| style.bg(plate_hover_fill()))
                    .child(
                        svg()
                            .path("icons/chevron-down.svg")
                            .size(px(12.))
                            .text_color(plate_ink(PLATE_BODY_INK)),
                    )
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_window_menu(event.position(), cx);
                    }))
            })
            .when(needs_permission, move |chip| {
                chip.cursor_pointer()
                    .hover(|style| style.bg(plate_hover_fill()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let app = app.clone();
                        // The picker dims every screen above System Settings,
                        // so it closes for the help; the main window comes
                        // back once the help does.
                        cx.defer(move |cx| {
                            crate::permission_help::show_from_picker(
                                crate::permission_help::Need::WindowControl { app },
                                cx,
                            )
                        });
                    })
            })
    }

    fn render_focus_toggle(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !FOCUS_SUPPORTED || !crate::foreign_window::can_arrange() {
            return None;
        }
        let theme = self.theme;
        let select = self.select.read(cx);
        let (focus, center) = (select.focus_window, select.focus_center);
        // Instant records the camera bubble off the screen, so with a camera
        // it keeps the screen region (see `instant_capture_window`).
        let camera = cx
            .global::<app_windows::AppWindows>()
            .main
            .read(cx)
            .is_ok_and(|view| {
                view.camera_selection().is_some() || view.camera_picture_selected(cx)
            });
        let title = if focus {
            tr::overlay::window::focus_disable()
        } else {
            tr::overlay::window::focus_enable()
        };
        let explanation = if select.recording_mode == Mode::Instant && camera {
            tr::overlay::window::focus_body_instant_camera()
        } else {
            tr::overlay::window::focus_body()
        };
        let card = self.glass_surface().id("window-focus");
        let hint = Hint::new(title)
            .body(explanation)
            .side(crate::ui::HintSide::Left);
        let accent = Hsla::from(theme.blue_9);
        // The hint belongs to the Focus row alone: Center on screen explains
        // itself under its title.
        let header = self
            .hinted(
                div().id("window-focus-header").relative(),
                "window-focus",
                hint,
                cx,
            )
            .h(px(52.))
            .pl(px(10.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            // The whole row is the switch's label, as a macOS form row is.
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                let focus = this.select.read(cx).focus_window;
                this.set_focus(!focus, cx);
            }))
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .bg(if focus {
                        accent
                    } else {
                        Theme::with_alpha(theme.gray_12, 0.08)
                    })
                    .child(
                        svg()
                            .path("icons/box-select.svg")
                            .size(px(17.))
                            .text_color(if focus {
                                gpui::white().into()
                            } else {
                                Hsla::from(theme.gray_12)
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .pr(px(14.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.gray_12)
                            .child(tr::overlay::window::focus_title()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme.gray_11)
                            .child(if focus {
                                tr::overlay::window::focus_on()
                            } else {
                                tr::overlay::window::focus_off()
                            }),
                    ),
            )
            .child(
                div().flex_shrink_0().child(
                    crate::ui::GlassSwitch::new("window-focus-toggle", focus, theme.is_dark())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            let focus = this.select.read(cx).focus_window;
                            this.set_focus(!focus, cx);
                        })),
                ),
            );
        let details = focus.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .px(px(12.))
                .pt(px(2.))
                .pb(px(10.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .text_color(theme.gray_11)
                        .child(explanation),
                )
                .child(div().h(px(1.)).bg(Theme::with_alpha(theme.gray_12, 0.08)))
                .child(
                    div()
                        .id("window-focus-center")
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            let center = this.select.read(cx).focus_center;
                            this.set_focus_center(!center, cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_height(px(16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.gray_12)
                                        .child(tr::overlay::window::center_title()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .line_height(px(14.))
                                        .text_color(theme.gray_11)
                                        .child(tr::overlay::window::center_description()),
                                ),
                        )
                        .child(
                            div().flex_shrink_0().child(
                                crate::ui::GlassSwitch::new(
                                    "window-focus-center-toggle",
                                    center,
                                    theme.is_dark(),
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let center = this.select.read(cx).focus_center;
                                        this.set_focus_center(!center, cx);
                                    },
                                )),
                            ),
                        ),
                )
        });
        Some(
            card.mb(px(10.))
                .w(px(300.))
                .flex()
                .flex_col()
                .when(focus, |card| {
                    card.border_1().border_color(accent.opacity(0.7))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header)
                .children(details),
        )
    }

    /// What each row of the window menu does.
    fn window_menu_entries(&self, window: AreaRect) -> Vec<(String, bool, AreaRect)> {
        use crate::window_arrange::{RATIOS, SIZES, fit_to_ratio, fit_to_size, matching_ratio};
        let work_area = self.controls_work_area;
        let scale = self.pixels_per_point();
        let current = matching_ratio(window);
        let recorded = (
            (window.width * scale).round() as u32,
            (window.height * scale).round() as u32,
        );
        let mut entries: Vec<(String, bool, AreaRect)> = RATIOS
            .into_iter()
            .map(|ratio| {
                (
                    format!("{}:{}", ratio.0, ratio.1),
                    current == Some(ratio),
                    fit_to_ratio(window, ratio, work_area),
                )
            })
            .collect();
        entries.extend(SIZES.into_iter().filter_map(|(name, width, height)| {
            fit_to_size(window, (width, height), scale, work_area).map(|frame| {
                (
                    format!("{name}  ·  {width} × {height}"),
                    recorded == (width, height),
                    frame,
                )
            })
        }));
        entries
    }

    fn active_window_logical(&self, cx: &App) -> Option<AreaRect> {
        self.select
            .read(cx)
            .active_window()
            .filter(|window| window.display_id == self.display_id)
            .map(|window| window.bounds.scaled(1. / self.capture_scale))
    }

    fn open_window_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(window) = self.active_window_logical(cx) else {
            return;
        };
        // The menu acts on this window until it closes, whatever the
        // pointer passes over on the way to a row.
        if let Some(active) = self.select.read(cx).active_window().cloned() {
            self.select
                .update(cx, |select, cx| select.set_pinned(active, cx));
        }
        let items: Vec<crate::ui::MenuItem> = self
            .window_menu_entries(window)
            .into_iter()
            .map(|(label, checked, _)| crate::ui::MenuItem::new(label, checked))
            .collect();
        self.mode_menu = None;
        self.countdown_menu = None;
        self.recording_options = None;
        self.device_menu = None;
        self.aspect_menu = None;
        self.window_menu = Some(crate::ui::MenuState::new(position, &items));
        cx.notify();
    }

    fn render_window_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.window_menu.as_ref()?;
        let window = self.active_window_logical(cx)?;
        let items = self
            .window_menu_entries(window)
            .into_iter()
            .map(|(label, checked, _)| crate::ui::MenuItem::new(label, checked))
            .collect();
        Some(
            crate::ui::Menu::plain(&self.theme, "overlay-window-menu", items, state)
                .on_select(cx.listener(|this, index: &usize, _, cx| {
                    this.choose_window_size(*index, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.window_menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn choose_window_size(&mut self, index: usize, cx: &mut Context<Self>) {
        self.window_menu = None;
        let frame = self
            .active_window_logical(cx)
            .and_then(|window| self.window_menu_entries(window).into_iter().nth(index))
            .map(|(_, _, frame)| frame);
        match frame {
            Some(frame) => self.arrange_active_window(Arrangement::Frame(frame), false, cx),
            None => cx.notify(),
        }
    }

    pub(crate) fn set_focus(&mut self, focus: bool, cx: &mut Context<Self>) {
        self.select.update(cx, |select, cx| {
            select.focus_window = focus;
            cx.notify();
        });
        let style = if focus {
            crate::store::WindowCaptureStyle::FocusedWindow
        } else {
            crate::store::WindowCaptureStyle::ScreenRegion
        };
        if !crate::store::set_store_setting(
            crate::store::GENERAL_SETTINGS,
            "windowCaptureStyle",
            serde_json::Value::from(crate::store::SettingsEnum::as_json(style)),
        ) {
            tracing::warn!("could not save the window capture style");
        }
        let Some(window) = self.active_window_logical(cx) else {
            cx.notify();
            return;
        };
        if focus {
            if self.select.read(cx).focus_center {
                let centred = crate::window_arrange::centre(window, self.controls_work_area);
                self.arrange_active_window(Arrangement::Frame(centred), true, cx);
            } else {
                cx.notify();
            }
        } else {
            let original = self
                .select
                .read(cx)
                .active_window()
                .and_then(|active| self.select.read(cx).arranged_original(&active.id).cloned());
            match original {
                Some(original) => {
                    self.arrange_active_window(Arrangement::PutBack(original), false, cx)
                }
                None => cx.notify(),
            }
        }
    }

    pub(crate) fn set_focus_center(&mut self, center: bool, cx: &mut Context<Self>) {
        self.select.update(cx, |select, cx| {
            select.focus_center = center;
            cx.notify();
        });
        if !crate::store::set_store_setting(
            crate::store::GENERAL_SETTINGS,
            "focusCenter",
            serde_json::Value::Bool(center),
        ) {
            tracing::warn!("could not save Focus centering");
        }
        if !self.select.read(cx).focus_window {
            return;
        }
        let Some(window) = self.active_window_logical(cx) else {
            return;
        };
        if center {
            let centred = crate::window_arrange::centre(window, self.controls_work_area);
            self.arrange_active_window(Arrangement::Frame(centred), true, cx);
        } else {
            let original = self
                .select
                .read(cx)
                .active_window()
                .and_then(|active| self.select.read(cx).arranged_original(&active.id).cloned());
            if let Some(original) = original {
                self.arrange_active_window(Arrangement::PutBack(original), false, cx);
            }
        }
    }

    /// Move the picked window (`Frame` in this overlay's logical points, or
    /// back where the picker found it), then follow wherever its app
    /// actually put it.
    fn arrange_active_window(
        &mut self,
        arrangement: Arrangement,
        raise: bool,
        cx: &mut Context<Self>,
    ) {
        self.arrange_active_window_after(arrangement, raise, false, cx);
    }

    /// [`Self::arrange_active_window`]; `after_prompt` marks the one retry
    /// that follows macOS asking the user to let Cap control the app.
    fn arrange_active_window_after(
        &mut self,
        arrangement: Arrangement,
        raise: bool,
        after_prompt: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(window) = self.select.read(cx).active_window().cloned() else {
            return;
        };
        let from = self
            .window_drawn
            .get()
            .unwrap_or(window.bounds.scaled(1. / self.capture_scale));
        self.select.update(cx, |select, cx| {
            select.remember_arranged(&window);
            select.set_pinned(window.clone(), cx);
        });
        let capture_scale = self.capture_scale;
        let (id, display) = (window.id.clone(), window.display_id.clone());
        let before = window.bounds;
        let requested = id.clone();
        let select = self.select.clone();
        let needs_app_choice = resize_needs_app_choice(&arrangement);
        let retry_frame = match &arrangement {
            Arrangement::Frame(frame) => Some(*frame),
            Arrangement::PutBack(_) => None,
        };
        cx.spawn(async move |this, cx| {
            let moved = crate::foreign_window::in_order(move || {
                let arranged = match arrangement {
                    Arrangement::Frame(frame) => {
                        crate::foreign_window::arrange(&id, &display, frame.scaled(capture_scale))
                    }
                    Arrangement::PutBack(original) => crate::foreign_window::put_back(&original),
                };
                if raise {
                    crate::foreign_window::raise(&id);
                }
                // The window list lags the move by a few frames: wait for the
                // new frame to show up, or the camera would see no move.
                let read = || {
                    scap_targets::Window::from_id(&id)
                        .as_ref()
                        .and_then(HoveredWindow::from_window)
                };
                let mut fresh = read();
                let deadline = Instant::now() + Duration::from_millis(500);
                while arranged
                    && fresh.as_ref().is_some_and(|fresh| fresh.bounds == before)
                    && Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(16));
                    fresh = read();
                }
                (arranged, fresh)
            })
            .await
            .unwrap_or((false, None));
            let (arranged, fresh) = moved;
            if !arranged {
                tracing::warn!("the picked window could not be arranged");
                // From macOS 27.3 Cap can hold the grant yet still not be
                // allowed to control this app (it is not one of the apps
                // chosen for Cap under System & App Protection Override).
                if needs_app_choice {
                    // An app set to "Ask First" makes macOS ask the user
                    // right now; let that prompt do its job and try again
                    // once it closes. Help only when nobody is asking, or
                    // the user said no.
                    if !after_prompt && let Some(frame) = retry_frame {
                        let asked = wait_for_app_control_prompt(cx).await;
                        cx.update(|cx| app_windows::lower_target_overlays(false, cx));
                        if asked {
                            let same = requested.clone();
                            this.update(cx, |this, cx| {
                                let still_picked = this
                                    .select
                                    .read(cx)
                                    .active_window()
                                    .is_some_and(|window| window.id == same);
                                if still_picked {
                                    this.arrange_active_window_after(
                                        Arrangement::Frame(frame),
                                        raise,
                                        true,
                                        cx,
                                    );
                                }
                            })
                            .ok();
                            return;
                        }
                    }
                    // Only for the window still picked in a live picker: the
                    // user may have moved on while the move was refused.
                    let still_picked = this
                        .update(cx, |_, cx| {
                            select
                                .read(cx)
                                .active_window()
                                .is_some_and(|window| window.id == requested)
                        })
                        .unwrap_or(false);
                    if !still_picked {
                        return;
                    }
                    let app = Some(window.app_name.clone()).filter(|name| !name.is_empty());
                    cx.update(|cx| {
                        crate::permission_help::show_from_picker(
                            crate::permission_help::Need::WindowControl { app },
                            cx,
                        )
                    });
                    return;
                }
            }
            // Only while this picker is still up with the same window picked:
            // a slow move must not replace a newer choice.
            let still_picked = this
                .update(cx, |_, cx| {
                    select
                        .read(cx)
                        .active_window()
                        .is_some_and(|window| window.id == requested)
                })
                .unwrap_or(false);
            if !still_picked {
                return;
            }
            if let Some(fresh) = fresh {
                // The camera bubble rides along, as it does to a newly
                // picked window.
                cx.update(|cx| app_windows::carry_camera_with_window(&window, &fresh, cx));
                select.update(cx, |select, cx| select.set_pinned(fresh, cx));
            }
            this.update(cx, |this, cx| {
                this.window_reshape = Some((from, Instant::now()));
                this.retake_backdrop_soon(cx);
                cx.notify();
            })
            .ok();
            cx.update(app_windows::refresh_target_overlays);
        })
        .detach();
    }

    fn render_camera_variant(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = if let Some(camera) = &self.inline_camera {
            let (width, height) = camera.read(cx).inline_size(self.display_size);
            div()
                .w(px(width))
                .h(px(height))
                .flex_none()
                .child(camera.clone())
                .into_any_element()
        } else {
            let (width, height) = crate::camera_window::inline_preview_size(
                &self.empty_camera_state,
                None,
                self.display_size,
            );
            div()
                .w(px(width))
                .h(px(height))
                .pt(px(crate::camera_window::CAMERA_TOOLBAR_HEIGHT))
                .child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .rounded(px(crate::camera_window::preview_radius(
                            &self.empty_camera_state,
                        )))
                        .border_1()
                        .border_color(plate_ink(0.14))
                        .bg(gpui::black())
                        .text_size(px(14.))
                        .text_color(plate_ink(CAMERA_EMPTY_INK))
                        .child(
                            svg()
                                .path("icons/camera.svg")
                                .size(px(32.))
                                .text_color(plate_ink(0.65)),
                        )
                        .child(tr::overlay::camera_only::select_camera()),
                )
                .into_any_element()
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0., 0., 0., CAMERA_SCRIM))
            .child(
                plate_heading(tr::main::target::camera_only())
                    .mb(px(16.))
                    .child(
                        div()
                            .max_w(px(360.))
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(plate_ink(PLATE_BODY_INK))
                            .child(tr::overlay::camera_only::description()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_center()
                    .w_full()
                    .px(px(24.))
                    .mb(px(16.))
                    .child(preview),
            )
            .child(self.render_controls_cluster(self.target(cx), false, cx))
    }

    fn render_audio_variant(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let main = cx.global::<app_windows::AppWindows>().main;
        let (has_microphone, system_audio) = main
            .read(cx)
            .map(|view| (view.microphone_selection().is_some(), view.system_audio()))
            .unwrap_or((false, false));
        let fill = if has_microphone {
            let fill = self.select.read(cx).microphone_fill;
            self.drawn_microphone_fill.set(Some(fill));
            fill
        } else {
            0.
        };
        let caption = if has_microphone {
            tr::overlay::audio_only::meter_hint()
        } else if system_audio {
            tr::overlay::audio_only::system_audio_only()
        } else {
            tr::overlay::audio_only::choose_source()
        };
        let dark = self.theme.is_dark();
        let stage = StageInk::for_theme(dark);
        let card_ink = |alpha: f32| gpui::hsla(0., 0., if dark { 1. } else { 0. }, alpha);
        let status_dot = if has_microphone {
            gpui::hsla(0.39, 0.62, 0.52, 1.)
        } else if system_audio {
            Hsla::from(self.theme.blue_9)
        } else {
            card_ink(0.45)
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0., 0., 0., AUDIO_SCRIM))
            // One stage holds the mode: its name and what it records, a live
            // meter that breathes with the microphone, and a line saying what
            // will be recorded. It follows the theme, like the controls under
            // it, and is near opaque so the copy reads over any wallpaper.
            .child(
                div()
                    .id("overlay-audio-meter")
                    .w(px(CLUSTER_WIDTH))
                    .mb(px(14.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .px(px(28.))
                    .pt(px(24.))
                    .pb(px(18.))
                    .rounded(px(16.))
                    .bg(audio_stage_fill(dark))
                    .border_1()
                    .border_color(card_ink(0.08))
                    .shadow(vec![
                        gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., 0.45),
                            offset: gpui::point(px(0.), px(18.)),
                            blur_radius: px(48.),
                            spread_radius: px(-8.),
                            inset: false,
                        },
                        gpui::BoxShadow {
                            color: plate_ink(if dark { 0.06 } else { 0.7 }),
                            offset: gpui::point(px(0.), px(1.)),
                            blur_radius: px(0.),
                            spread_radius: px(0.),
                            inset: true,
                        },
                    ])
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .mb(px(18.))
                            .text_center()
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(card_ink(stage.title))
                                    .child(tr::main::target::audio_only()),
                            )
                            .child(
                                div()
                                    .max_w(px(360.))
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .text_color(card_ink(stage.body))
                                    .child(tr::overlay::audio_only::description()),
                            ),
                    )
                    .child(self.render_level_bars(fill, has_microphone))
                    .child(
                        div()
                            .mt(px(14.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(div().size(px(6.)).rounded_full().bg(status_dot))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(card_ink(stage.caption))
                                    .child(caption),
                            ),
                    ),
            )
            .child(self.render_controls_cluster(self.target(cx), false, cx))
    }

    /// The meter: bars mirrored about a centre line, tallest in the middle,
    /// each swaying a little out of step with its neighbours while the
    /// microphone is live, so the stage breathes with the voice rather than
    /// jumping as one block. Silent, it rests as a faint outline.
    fn render_level_bars(&self, fill: f32, live: bool) -> impl IntoElement {
        // Light ink on the dark card, dark ink on the light one.
        let lightness = if self.theme.is_dark() { 1. } else { 0. };
        const BARS: usize = 41;
        const MAX_HEIGHT: f32 = 72.;
        const MIN_HEIGHT: f32 = 3.;
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let fill = if fill.is_finite() {
            fill.clamp(0., 1.)
        } else {
            0.
        };
        // Quiet speech still reads: the level is eased up from the floor.
        let fill = fill.sqrt();
        let seconds = START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f32();
        let accent = Hsla::from(self.theme.blue_9);
        div()
            .h(px(MAX_HEIGHT))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .children((0..BARS).map(move |index| {
                let offset = index as f32 - (BARS - 1) as f32 / 2.;
                let envelope = (std::f32::consts::FRAC_PI_2 * offset / ((BARS - 1) as f32 / 2.))
                    .cos()
                    .powf(1.4);
                let sway = 0.72
                    + 0.28 * (seconds * 7.0 + index as f32 * 0.9).sin()
                    + 0.12 * (seconds * 11.0 - index as f32 * 1.7).sin();
                // At rest the bars hold a faint outline of a voice, so the
                // stage reads as a meter before any sound arrives.
                let resting = 0.1 * envelope * (0.7 + 0.3 * ((index * 7 % 5) as f32 / 4.));
                let level = if live {
                    (fill * envelope * sway.clamp(0.4, 1.0)).max(resting)
                } else {
                    resting
                };
                let height = MIN_HEIGHT + (MAX_HEIGHT - MIN_HEIGHT) * level;
                // Louder bars warm from white toward the accent.
                let color = if live {
                    let ink = gpui::hsla(0., 0., lightness, 0.55 + 0.4 * level);
                    if level > 0.55 { accent } else { ink }
                } else {
                    gpui::hsla(0., 0., lightness, 0.3)
                };
                div()
                    .w(px(3.))
                    .h(px(height.max(MIN_HEIGHT)))
                    .rounded_full()
                    .bg(color)
            }))
    }

    /// System audio: the switch, with the recording settings button standing
    /// beside the row, both shared with the main window. A click anywhere
    /// else on the row flips the switch too.
    fn render_system_audio_control(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let main = cx.global::<app_windows::AppWindows>().main;
        let Ok(view) = main.read(cx) else {
            return div().into_any_element();
        };
        let enabled = view.system_audio();
        let theme = self.theme;
        let flip = move |cx: &mut App| {
            cx.defer(move |cx| {
                if let Err(error) = main.update(cx, |view, _, cx| {
                    let enabled = view.system_audio();
                    view.set_system_audio(!enabled, cx);
                }) {
                    tracing::warn!(%error, "could not change the system audio setting");
                }
                app_windows::refresh_target_overlays(cx);
            });
        };
        let open = self.recording_options.is_some();
        let row = div()
            .id("overlay-system-audio")
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(8.))
            .pr(px(4.))
            .h(px(42.))
            .flex_1()
            .min_w_0()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.gray_5)
            .bg(theme.gray_3)
            .text_color(theme.gray_12)
            .overflow_hidden()
            .child(
                svg()
                    .path("icons/volume-2.svg")
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(theme.gray_11),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .child(crate::recording_options::system_audio_label()),
            )
            .child(crate::recording_options::switch(
                &theme,
                "overlay-system-audio",
                enabled,
                false,
                move |_, _, cx| flip(cx),
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                flip(cx);
            });
        let cog = crate::recording_options::cog_button(
            &theme,
            "overlay-system-audio",
            open,
            self.recording_options_cog.clone(),
            move |button| {
                button
                    .size(px(42.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.gray_5)
                    .bg(if open { theme.gray_5 } else { theme.gray_3 })
                    .when(!open, |button| {
                        button.hover(move |style| style.bg(theme.gray_4))
                    })
                    .active(move |style| style.bg(theme.gray_5))
            },
            cx.listener(|this, _, _, cx| this.toggle_recording_options(cx)),
        );
        div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .w_full()
            .child(row)
            .child(cog)
            .into_any_element()
    }

    fn toggle_recording_options(&mut self, cx: &mut Context<Self>) {
        self.mode_menu = None;
        self.countdown_menu = None;
        self.device_menu = None;
        self.aspect_menu = None;
        self.window_menu = None;
        self.recording_options = match self.recording_options {
            Some(_) => None,
            None => Some(crate::recording_options::Options::load()),
        };
        cx.notify();
    }

    fn render_recording_options(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let options = self.recording_options?;
        if self.recording_mode(cx) == Mode::Screenshot {
            return None;
        }
        crate::recording_options::popover(
            &self.theme,
            "overlay-recording-options",
            options,
            &self.recording_options_cog,
            // As wide as the panel's rows, and over the desktop below the
            // cluster when it fits there.
            CLUSTER_WIDTH - 24.,
            Some(self.controls_work_area.clamped(self.display_size).bottom()),
            cx.listener(|this, change: &crate::recording_options::Change, _, cx| {
                if let Some(options) = this.recording_options.as_mut() {
                    options.apply(*change, cx);
                }
                cx.notify();
            }),
            cx.listener(|this, _, _, cx| {
                this.recording_options = None;
                cx.notify();
                // The overlays sit above every window, so they step aside
                // the way Escape does before Settings opens.
                cx.defer(|cx| {
                    app_windows::dismiss_target_overlays(cx);
                    app_windows::open_recording_settings(cx);
                });
            }),
            cx.listener(|this, _: &(), _, cx| {
                this.recording_options = None;
                cx.notify();
            }),
        )
    }

    /// The crop overlay: `bg-black/45` outside the selection, a `border-white/50`
    /// region with eight handles, a size readout on top and the start cluster
    /// placed against the crop.
    fn render_area_variant(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let hint_started = self.selection_hint_started.take();
        if std::mem::take(&mut self.area_camera_pending) {
            self.sync_area_camera(cx);
        }
        let desktop_area = self.select.read(cx).desktop_area.clone();
        if let Some(shared) = desktop_area {
            return self.render_desktop_area_variant(shared, window, cx);
        }

        self.sync_all_in_one_owner(cx);
        let interacting = self.drag.is_some();
        // `shouldShowOverlay = isInteracting() || isActiveDisplay()`. Quick
        // Capture's selection and bar also stay up while the pointer is on
        // another display.
        let pointer_here = interacting || self.is_active_display(window, cx);
        let visible = self.recording_area || pointer_here || self.hud_holds_selection(cx);
        let crop = self.crop;
        let shown = self.displayed_crop(window);
        if self.reshape.is_some() {
            self.frames.keep_moving(cx);
        }
        let min = area_min_size(self.select.read(cx).recording_mode);
        let valid = crop.is_some_and(|crop| crop.is_valid_for(min));
        let interactive = !self.recording_area;
        let editable = interactive && !self.area_locked;
        let scrolling = crate::scrolling_capture::picker_armed();
        let picking_window =
            scrolling && editable && crop.is_none() && !interacting && pointer_here;
        if picking_window && cfg!(target_os = "macos") {
            self.load_screenshot_windows(cx);
            self.update_window_hover();
        }
        let window_preview = self
            .window_hover
            .as_ref()
            .filter(|_| picking_window)
            .and_then(|hovered| {
                scrolling_window_crop(
                    hovered,
                    &self.display_id,
                    self.display_size,
                    self.capture_scale,
                )
            });
        if interactive && !self.area_windows_requested {
            self.load_area_windows(cx);
        }

        let mut root = div()
            .id("area-root")
            .size_full()
            .relative()
            .when(interactive, |this| {
                this.when(editable, |this| {
                    this.cursor(if window_preview.is_some() {
                        gpui::CursorStyle::PointingHand
                    } else {
                        gpui::CursorStyle::Crosshair
                    })
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                        this.pointer_modifiers = event.modifiers;
                        this.area_mouse_down(event.position, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                        if !this.screenshot_aids(cx) {
                            return;
                        }
                        // gpui reports a press with ⌃ held as a
                        // secondary one: it starts a selection as any
                        // press does.
                        if crate::capture_overlay::control_click_now() {
                            this.pointer_modifiers =
                                crate::capture_overlay::with_control(event.modifiers);
                            this.area_mouse_down(event.position, cx);
                            return;
                        }
                        // A right-click leaves the screenshot picker
                        // with nothing taken.
                        this.drag = None;
                        this.dismiss(cx);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                        // A release with ⌃ held arrives as a secondary
                        // one. A real secondary press has already closed
                        // the picker, so a drag still going is the
                        // primary button's.
                        if this.screenshot_aids(cx) && this.drag.is_some() {
                            this.pointer_modifiers =
                                crate::capture_overlay::with_control(event.modifiers);
                            this.area_mouse_up(event.position, snap_off(&event.modifiers), cx);
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                    this.track_pointer(event.position, event.modifiers, window, cx);
                    this.area_hover_at(event.position, window, cx);
                    let point = (f32::from(event.position.x), f32::from(event.position.y));
                    if this.all_in_one_shown(cx) {
                        this.hud_track(point, cx);
                    }
                    this.shift_changed_while_drawing(point, cx);
                    if !cfg!(windows) {
                        this.area_mouse_move(event.position, snap_off(&event.modifiers), cx);
                    }
                }))
                .on_modifiers_changed(cx.listener(
                    |this, event: &gpui::ModifiersChangedEvent, window, cx| {
                        if let Some(pointer) = this.pointer {
                            let position = gpui::point(px(pointer.0), px(pointer.1));
                            this.track_pointer(position, event.modifiers, window, cx);
                            if this.shift_changed_while_drawing(pointer, cx) {
                                this.area_mouse_move(position, snap_off(&event.modifiers), cx);
                            }
                        }
                    },
                ))
                .when(cfg!(windows), |this| this.child(self.area_drag_events(cx)))
                .when(!cfg!(windows), |this| {
                    this.on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                            this.pointer_modifiers = event.modifiers;
                            this.area_mouse_up(event.position, snap_off(&event.modifiers), cx);
                        }),
                    )
                })
            })
            .when(
                !cfg!(windows) && interactive && self.drag.is_some(),
                |root| root.child(self.drag_beyond_display(cx)),
            );

        if !visible {
            // `classList={{ "opacity-0 pointer-events-none": !shouldShowOverlay() }}`.
            // X11 learns which display the pointer is on from a poll, so a
            // press right as the pointer arrives here would land before this
            // display is active: it stays able to take it, drawn clear.
            if cfg!(target_os = "linux") {
                return root.opacity(0.);
            }
            return root.invisible();
        }

        // The occluder: four `bg-black/45` rectangles around the crop (one
        // full-screen rectangle while nothing is drawn). The screenshot
        // picker leaves the screen undimmed; scrolling capture has its own
        // wash.
        let shot = self.screenshot_aids(cx) && !scrolling;
        let drawing_shot = shot && matches!(self.drag, Some(AreaDrag::Draw { .. }));
        let dim: Hsla = if scrolling {
            let fade = crate::scrolling_capture::picker_dim_progress();
            if fade.is_some() {
                window.request_animation_frame();
                self.frames.keep_moving(cx);
            }
            crate::scrolling_capture::DIM.opacity(fade.unwrap_or(1.))
        } else if self.all_in_one_shown(cx) {
            // All-In-One keeps the screen dimmed around its selection.
            gpui::hsla(0., 0., 0., ALL_IN_ONE_DIM)
        } else if shot {
            gpui::transparent_black()
        } else if crop.is_none() && !interacting && !self.recording_area {
            gpui::hsla(0., 0., 0., AREA_HINT_SCRIM)
        } else {
            gpui::hsla(0., 0., 0., AREA_SCRIM)
        };
        root = match shown.or(window_preview) {
            None => root.child(div().absolute().inset_0().bg(dim)),
            Some(crop) => root
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(px(crop.x.max(0.)))
                        .bg(dim),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(px((self.display_size.0 - crop.right()).max(0.)))
                        .bg(dim),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(crop.x))
                        .w(px(crop.width))
                        .h(px(crop.y.max(0.)))
                        .bg(dim),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(px(crop.x))
                        .w(px(crop.width))
                        .h(px((self.display_size.1 - crop.bottom()).max(0.)))
                        .bg(dim),
                ),
        };

        if let Some(bounds) = window_preview {
            root = root.child(
                div()
                    .absolute()
                    .left(px(bounds.x))
                    .top(px(bounds.y))
                    .w(px(bounds.width))
                    .h(px(bounds.height))
                    .rounded(px(crate::focus_border::WINDOW_RADIUS))
                    .bg(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), 0.08))
                    .border_2()
                    .border_color(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), 0.9)),
            );
        }
        if let Some(shown) = shown {
            // Drawing under the All-In-One HUD shows a bare cut-out: no
            // handles, size label or grid.
            let hud = self.all_in_one_shown(cx);
            let hud_drawing = hud && matches!(self.drag, Some(AreaDrag::Draw { .. }));
            if drawing_shot && !hud {
                root = root.child(crate::capture_overlay::drawn_selection((
                    shown.x,
                    shown.y,
                    shown.width,
                    shown.height,
                )));
            } else {
                root = if hud {
                    root.child(self.render_all_in_one_selection(shown, editable && !hud_drawing))
                } else {
                    root.child(self.render_crop_region(shown, editable))
                };
                if interactive && self.drag.is_some() && !hud {
                    root = root
                        .child(render_thirds(shown))
                        .child(self.render_area_size(shown));
                }
            }
            if interactive && self.area_locked {
                root = root.child(self.render_locked_badge(shown, cx));
            } else if let Some(ratio) = self
                .area_snapped
                .filter(|_| interactive && self.active_area_ratio(cx).is_none())
            {
                root = root.child(self.render_snapped_ratio(shown, ratio));
            }
        }

        root = root.children(self.render_snap_guides());
        if self.recording_area {
            return root;
        }
        // A display kept up for its selection leaves the cursor to the
        // display the pointer is on.
        if self.picks_with_crosshair(cx) && !scrolling && pointer_here {
            self.show_picker_cursor(cx);
        }
        if self.screenshot_aids(cx) && !scrolling {
            // All-In-One draws no crosshair, magnifier or readout over its
            // selection, whatever the crosshair setting.
            if !self.all_in_one_shown(cx) {
                root = root.children(self.render_capture_aids(window, cx));
                if self.key_hints && self.is_active_display(window, cx) {
                    let usable = self.controls_work_area;
                    root = root.child(crate::capture_overlay::key_hint_strip(
                        self.display_size,
                        usable.y + usable.height,
                        crate::capture_overlay::PickerMode::current(cx),
                        self.theme.is_dark(),
                    ));
                }
            }
        }
        if crop.is_none() && !interacting && !scrolling && !shot && !self.all_in_one_shown(cx) {
            root = root.child(self.render_selection_hint(hint_started, window, cx));
        }
        if scrolling {
            if let Some(selection) = crop.filter(|_| !interacting) {
                root = root.child(crate::scrolling_capture::picker_controls(
                    selection,
                    self.controls_work_area.clamped(self.display_size),
                    cx,
                    cx.listener(|this, _, window, cx| this.start_recording(window, cx)),
                ));
            } else if pointer_here
                && let Some(text) = crate::scrolling_capture::picker_hint_text(
                    crop.is_some(),
                    interacting,
                    !self.window_stack_loaded
                        || self
                            .window_stack
                            .as_ref()
                            .is_some_and(|stack| !stack.is_empty()),
                )
            {
                let usable = self.controls_work_area;
                root = root.child(crate::scrolling_capture::picker_hint(
                    self.display_size,
                    usable.y + usable.height,
                    text,
                    self.theme.is_dark(),
                ));
            }
            // No area toolbar while scrolling, dragging or not.
            return root;
        }
        // The reference draws nothing but the wash and the size while an
        // area is being drawn. Quick Capture's bar stays up.
        if drawing_shot && !self.all_in_one_shown(cx) {
            return root;
        }
        if self.all_in_one_shown(cx) {
            return root
                .children(self.render_all_in_one_window(cx))
                .children(self.render_all_in_one(shown, window.scale_factor(), cx))
                .children(self.render_all_in_one_help(cx));
        }
        root = root.child(self.render_area_toolbar(crop, valid, cx));
        if crop.is_some() {
            root.child(self.render_area_controls(shown, valid, cx))
        } else {
            root
        }
    }

    fn render_desktop_area_variant(
        &mut self,
        shared: SharedDesktopArea,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let slice = self
            .monitor_rect()
            .and_then(|mon| desktop_physical_to_local_slice(shared.bounds, &mon));
        let recording = self.recording_area || shared.recording;
        let interactive = !recording;
        let visible = if recording {
            slice.is_some()
        } else {
            slice.is_some() || self.drag.is_some() || self.is_active_display(window, cx)
        };
        let min = area_min_size(self.select.read(cx).recording_mode);
        let valid = shared.bounds.is_valid_for(min) && shared.screens.len() >= 2;
        let is_controls_display = shared.controls_display == self.display_id;

        let mut root = div()
            .id("area-root")
            .size_full()
            .relative()
            .when(interactive, |this| {
                this.cursor(gpui::CursorStyle::Crosshair)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                            this.area_mouse_down(event.position, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.track_pointer(event.position, event.modifiers, window, cx);
                        this.area_hover_at(event.position, window, cx);
                    }))
                    .child(self.area_drag_events(cx))
            });

        if !visible {
            return root.invisible();
        }

        let dim: Hsla = gpui::hsla(0., 0., 0., 0.45);
        root = match slice {
            None => root.child(div().absolute().inset_0().bg(dim)),
            Some(slice) => {
                let crop = slice.rect;
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(px(crop.x.max(0.)))
                        .bg(dim),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(px((self.display_size.0 - crop.right()).max(0.)))
                        .bg(dim),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(crop.x))
                        .w(px(crop.width))
                        .h(px(crop.y.max(0.)))
                        .bg(dim),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(px(crop.x))
                        .w(px(crop.width))
                        .h(px((self.display_size.1 - crop.bottom()).max(0.)))
                        .bg(dim),
                )
            }
        };

        if let Some(slice) = slice {
            root = root.child(self.render_crop_region_with_open_edges(
                slice.rect,
                [
                    slice.open_left,
                    slice.open_right,
                    slice.open_top,
                    slice.open_bottom,
                ],
                interactive,
            ));
            if interactive && shared.drag_pointer.is_some() && is_controls_display {
                root = root.child(self.render_area_size_with_label(
                    slice.rect,
                    shared.bounds.width,
                    shared.bounds.height,
                ));
            }
        }

        if recording {
            return root;
        }
        if self.screenshot_aids(cx) {
            root = root.children(self.render_capture_aids(window, cx));
        }
        if is_controls_display {
            root = root.child(self.render_area_toolbar(Some(shared.bounds), valid, cx));
            if let Some(slice) = slice {
                root = root.child(self.render_area_controls(Some(slice.rect), valid, cx));
            }
        }
        root
    }

    fn render_crop_region(&self, crop: AreaRect, interactive: bool) -> impl IntoElement {
        self.render_crop_region_with_open_edges(crop, [false; 4], interactive)
    }

    /// A drag that leaves this overlay for another display keeps going: the
    /// selection holds at this display's edge, and the release still ends
    /// it. gpui's element listeners only hear the pointer over the window,
    /// so these listen to the whole window and take what lands outside it.
    fn drag_beyond_display(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let outside = |window: &Window, position: Point<Pixels>| {
                    let size = window.viewport_size();
                    position.x < px(0.)
                        || position.y < px(0.)
                        || position.x >= size.width
                        || position.y >= size.height
                };
                let moved = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Bubble
                        || event.pressed_button != Some(MouseButton::Left)
                        || !outside(window, event.position)
                    {
                        return;
                    }
                    moved
                        .update(cx, |this, cx| {
                            this.area_mouse_move(event.position, snap_off(&event.modifiers), cx)
                        })
                        .ok();
                });
                let released = this.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !outside(window, event.position)
                    {
                        return;
                    }
                    released
                        .update(cx, |this, cx| {
                            this.pointer_modifiers = event.modifiers;
                            this.area_mouse_up(event.position, snap_off(&event.modifiers), cx);
                        })
                        .ok();
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// The zones carry only a cursor: the drag itself is dispatched from the
    /// root's mouse-down through [`Self::area_zone_at`], so a grab that starts
    /// a pixel outside the handle still resizes. The dark line outside the
    /// white border keeps the bounds visible over light content.
    fn render_crop_region_with_open_edges(
        &self,
        crop: AreaRect,
        open: [bool; 4],
        interactive: bool,
    ) -> impl IntoElement {
        let [open_left, open_right, open_top, open_bottom] = open;
        let hover = self
            .area_hover
            .filter(|_| interactive && self.drag.is_none());
        let moving = matches!(
            self.drag,
            Some(AreaDrag::Move { .. } | AreaDrag::DesktopMove { .. })
        );
        let resizing = match self.drag {
            Some(AreaDrag::Resize { handle, .. } | AreaDrag::DesktopResize { handle, .. }) => {
                Some(handle)
            }
            _ => None,
        };
        let border_color = gpui::hsla(0., 0., 1., if interactive { 0.95 } else { 0.7 });
        let outer_color = gpui::hsla(0., 0., 0., 0.45);
        let scrolling = crate::scrolling_capture::picker_armed();
        let mut region = div()
            .absolute()
            .left(px(crop.x))
            .top(px(crop.y))
            .w(px(crop.width))
            .h(px(crop.height))
            .when(!scrolling, |this| {
                this.when(!open_left, |this| this.border_l_2())
                    .when(!open_right, |this| this.border_r_2())
                    .when(!open_top, |this| this.border_t_2())
                    .when(!open_bottom, |this| this.border_b_2())
                    .border_color(border_color)
            })
            .when(hover == Some(AreaZone::Inside) || moving, |this| {
                this.bg(gpui::hsla(0., 0., 1., 0.06))
            })
            .when(interactive, |this| {
                this.cursor(if moving {
                    gpui::CursorStyle::ClosedHand
                } else {
                    gpui::CursorStyle::OpenHand
                })
            })
            .when(!scrolling, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(if open_top { 0. } else { -3. }))
                        .left(px(if open_left { 0. } else { -3. }))
                        .right(px(if open_right { 0. } else { -3. }))
                        .bottom(px(if open_bottom { 0. } else { -3. }))
                        .when(!open_left, |this| this.border_l_1())
                        .when(!open_right, |this| this.border_r_1())
                        .when(!open_top, |this| this.border_t_1())
                        .when(!open_bottom, |this| this.border_b_1())
                        .border_color(outer_color),
                )
            });

        if !scrolling
            && hover == Some(AreaZone::Inside)
            && crop.width >= 220.
            && crop.height >= 120.
        {
            region = region.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .rounded_full()
                            .bg(gpui::hsla(0., 0., 0., 0.62))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(gpui::white())
                            .child(
                                svg()
                                    .path("icons/move.svg")
                                    .size(px(13.))
                                    .text_color(gpui::white()),
                            )
                            .child(tr::overlay::area::drag_to_move()),
                    ),
            );
        }

        for handle in AreaHandle::ALL.into_iter().filter(|handle| {
            interactive
                && !(handle.west() && open_left)
                && !(handle.east() && open_right)
                && !(handle.north() && open_top)
                && !(handle.south() && open_bottom)
        }) {
            let mut zone = area_handle_zone(handle);

            // Edge grips are left off a side too short to hold one clear of
            // the corners.
            let hot = hover == Some(AreaZone::Handle(handle)) || resizing == Some(handle);
            let horizontal = handle.north() || handle.south();
            let side = if horizontal { crop.width } else { crop.height };
            let knob = if handle.is_corner() {
                let size = if hot { 18. } else { 14. };
                Some(div().size(px(size)))
            } else if side >= 80. {
                let (long, short) = if hot { (36., 10.) } else { (28., 8.) };
                let (width, height) = if horizontal {
                    (long, short)
                } else {
                    (short, long)
                };
                Some(div().w(px(width)).h(px(height)))
            } else {
                None
            };
            if scrolling {
                zone = zone.child(crate::scrolling_capture::handle_knob(
                    handle.is_corner(),
                    horizontal,
                    handle.west(),
                    handle.north(),
                    AREA_HANDLE_GRAB,
                ));
            } else if let Some(knob) = knob {
                zone = zone.flex().items_center().justify_center().child(
                    knob.rounded_full()
                        .bg(gpui::white())
                        .border_1()
                        .border_color(gpui::hsla(0., 0., 0., 0.35))
                        .shadow_md(),
                );
            }

            region = region.child(zone);
        }

        region
    }

    fn render_snap_guides(&self) -> Vec<gpui::AnyElement> {
        self.snap_guides
            .iter()
            .map(|guide| {
                let color = gpui::rgb(0xFF3B6B);
                match guide.axis {
                    GuideAxis::V => div()
                        .absolute()
                        .left(px(guide.pos as f32 * self.display_size.0))
                        .top(px(guide.start as f32 * self.display_size.1))
                        .w(px(1.))
                        .h(px((guide.end - guide.start) as f32 * self.display_size.1))
                        .bg(color)
                        .into_any_element(),
                    GuideAxis::H => div()
                        .absolute()
                        .top(px(guide.pos as f32 * self.display_size.1))
                        .left(px(guide.start as f32 * self.display_size.0))
                        .h(px(1.))
                        .w(px((guide.end - guide.start) as f32 * self.display_size.0))
                        .bg(color)
                        .into_any_element(),
                }
            })
            .collect()
    }

    fn render_selection_hint(
        &mut self,
        started: Option<Instant>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let cursor_path = if cfg!(target_os = "windows") {
            "onboarding/cursor-windows.svg"
        } else {
            "onboarding/cursor-macos.svg"
        };
        let started = started.unwrap_or_else(Instant::now);
        self.selection_hint_started = Some(started);
        // Reduced motion holds the first frame, as gpui's animations do.
        let progress = if cx.reduce_motion() {
            0.
        } else {
            if self.selection_hint_redraw.is_none() {
                self.selection_hint_redraw = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(SELECTION_HINT_FRAME).await;
                    this.update_in(cx, |this, window, cx| {
                        this.selection_hint_redraw = None;
                        repaint(window, cx);
                    })
                    .ok();
                }));
            }
            selection_hint_progress(started.elapsed())
        };
        let drag = selection_drag_progress(progress);
        let selection = div()
            .absolute()
            .left(px(41.))
            .top(px(26.))
            .border_1()
            .border_color(gpui::hsla(0., 0., 1., 0.82))
            .bg(linear_gradient(
                135.,
                linear_color_stop(gpui::hsla(0.55, 1., 0.72, 0.4), 0.),
                linear_color_stop(gpui::hsla(0.62, 1., 0.59, 0.2), 1.),
            ))
            .w(px(10. + 58. * drag))
            .h(px(8. + 44. * drag));
        let cursor = img(cursor_path)
            .absolute()
            .left(px(41. + 68. * drag))
            .top(px(26. + 52. * drag))
            .w(px(18.))
            .h(px(26.));
        let (scale, opacity) = if (0.1..0.12).contains(&progress) {
            (
                (progress - 0.1) / 0.02 * 0.2,
                (progress - 0.1) / 0.02 * 0.95,
            )
        } else if (0.12..0.18).contains(&progress) {
            (
                0.2 + (progress - 0.12) / 0.06 * 0.65,
                0.95 * (1. - (progress - 0.12) / 0.06),
            )
        } else {
            (0., 0.)
        };
        let size = 20. * scale;
        let click = div()
            .absolute()
            .rounded_full()
            .border_2()
            .border_color(gpui::hsla(0., 0., 1., 0.85))
            .left(px(41. + 68. * drag + 9. - size / 2.))
            .top(px(26. + 52. * drag + 14.3 - size / 2.))
            .size(px(size))
            .opacity(opacity);

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(20.))
                    .child(
                        div()
                            .relative()
                            .w(px(152.))
                            .h(px(104.))
                            .mb(px(4.))
                            .child(img("icons/monitor.svg").size_full())
                            .child(
                                div()
                                    .absolute()
                                    .left(px(4.5))
                                    .top(px(4.5))
                                    .w(px(143.))
                                    .h(px(94.5))
                                    .overflow_hidden()
                                    .child(selection)
                                    .child(click)
                                    .child(cursor),
                            ),
                    )
                    .child(
                        div()
                            .max_w(px((self.display_size.0 - 48.).max(0.)))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .text_center()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(plate_ink(PLATE_TITLE_INK))
                                    .child(tr::overlay::area::hint()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(plate_ink(PLATE_BODY_INK))
                                    .child(tr::overlay::area::fit_window_hint()),
                            ),
                    ),
            )
    }

    fn compact_area_toolbar(&self, cx: &App) -> bool {
        (self.screenshot_aids(cx) && self.crop.is_none()) || self.display_size.0 < 640.
    }

    fn render_area_toolbar(
        &self,
        crop: Option<AreaRect>,
        valid: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let compact = self.compact_area_toolbar(cx);
        let selected = crop.is_some();
        let locked = self.area_locked;
        let select = self.select.read(cx);
        let area_ratio = select.area_ratio;
        let show_lock = select.desktop_area.is_none();
        let mode = self
            .screenshot_aids(cx)
            .then(|| crate::capture_overlay::PickerMode::current(cx));
        let label = match crop.filter(|_| valid) {
            Some(crop) => format!("{} × {}", crop.width.round(), crop.height.round()),
            None if area_ratio.is_some() && mode.is_some() => tr::overlay::area::hint().to_string(),
            None => mode.map_or_else(
                || tr::overlay::area::draw().to_string(),
                crate::capture_overlay::PickerMode::help,
            ),
        };
        let badge = mode.and_then(crate::capture_overlay::PickerMode::badge);
        let divider = || {
            div()
                .h(px(18.))
                .w(px(1.))
                .mx(px(3.))
                .flex_shrink_0()
                .bg(Theme::with_alpha(theme.gray_12, 0.13))
        };
        let icon_button = |id: &'static str, icon: &'static str| {
            div()
                .id(id)
                .size(px(AREA_TOOLBAR_BUTTON))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.))
                .cursor_pointer()
                .group(id)
                .hover(move |style| style.bg(Theme::with_alpha(theme.gray_12, 0.08)))
                .active(move |style| style.bg(Theme::with_alpha(theme.gray_12, 0.14)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // An svg takes its own text colour, not its parent's.
                .child(
                    svg()
                        .path(icon)
                        .size(px(16.))
                        .text_color(theme.gray_11)
                        .group_hover(id, move |style| style.text_color(theme.gray_12)),
                )
        };
        let in_more = area_ratio.is_some_and(|ratio| !QUICK_AREA_RATIOS.contains(&Some(ratio)));
        let chips = QUICK_AREA_RATIOS.iter().enumerate().map(|(index, ratio)| {
            let selected = area_ratio == *ratio;
            let ratio = *ratio;
            div()
                .id(("area-ratio", index))
                .role(gpui::Role::Button)
                .aria_label(area_ratio_label(ratio))
                .aria_selected(selected)
                .h(px(32.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .text_size(px(12.))
                .font_weight(FontWeight::NORMAL)
                .when(selected, |chip| {
                    chip.bg(Theme::with_alpha(theme.gray_12, 0.12))
                        .text_color(theme.gray_12)
                })
                .when(!selected, |chip| {
                    chip.text_color(theme.gray_11)
                        .hover(move |style| style.bg(Theme::with_alpha(theme.gray_12, 0.08)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.set_area_ratio(ratio, cx)))
                .child(area_ratio_label(ratio))
        });

        div()
            .absolute()
            // `top-12` on macOS, centred by hand: gpui has no translate.
            .top(px(AREA_TOOLBAR_TOP))
            .left_0()
            .w(px(self.display_size.0))
            .flex()
            .justify_center()
            .child(
                crate::capture_overlay::picker_surface(theme.is_dark())
                    .occlude()
                    .max_w(px((self.display_size.0 - 24.).max(0.)))
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .p(px(AREA_TOOLBAR_PADDING))
                    .text_color(theme.gray_12)
                    .when(!compact || mode.is_some() || selected, |bar| {
                        bar.child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(10.))
                                .when(mode.is_some(), |label| {
                                    label.child(
                                        svg()
                                            .path(badge.map_or("icons/area.svg", |(icon, _)| icon))
                                            .size(px(16.))
                                            .flex_shrink_0()
                                            .text_color(theme.gray_12),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(13.))
                                        .line_height(px(18.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .when(selected, |label| label.truncate())
                                        .child(label),
                                ),
                        )
                        .child(divider())
                    })
                    .when(!compact, |bar| {
                        bar.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .p(px(2.))
                                .rounded(px(11.))
                                .bg(Theme::with_alpha(theme.gray_12, 0.055))
                                .children(chips),
                        )
                    })
                    .child(
                        self.hinted(
                            crate::ui::Menu::trigger(
                                icon_button("area-ratio-more", "icons/ratio.svg")
                                    .role(gpui::Role::Button)
                                    .aria_label(tr::overlay::area::more_ratios_title())
                                    .when(compact, |button| {
                                        button
                                            .w_auto()
                                            .px(px(9.))
                                            .gap(px(6.))
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .whitespace_nowrap()
                                            .child(area_ratio_label(area_ratio))
                                            .child(
                                                svg()
                                                    .path("icons/chevron-down.svg")
                                                    .size(px(12.))
                                                    .text_color(theme.gray_11),
                                            )
                                    })
                                    .when(in_more || self.aspect_menu.is_some(), |button| {
                                        button.bg(Theme::with_alpha(theme.gray_12, 0.12))
                                    }),
                                cx.listener(|this, bounds, _, cx| {
                                    cx.stop_propagation();
                                    this.open_aspect_menu(*bounds, cx);
                                }),
                            ),
                            "area-ratio-more",
                            Hint::new(tr::overlay::area::more_ratios_title())
                                .body(tr::overlay::area::more_ratios_body()),
                            cx,
                        ),
                    )
                    .child(divider())
                    .when(selected, |bar| {
                        bar.child(
                            self.hinted(
                                icon_button("area-reset", "icons/rotate-ccw.svg")
                                    .role(gpui::Role::Button)
                                    .aria_label(tr::overlay::area::reset_title())
                                    .on_click(cx.listener(|this, _, _, cx| this.reset_area(cx))),
                                "area-reset",
                                Hint::new(tr::overlay::area::reset_title())
                                    .body(tr::overlay::area::reset_body()),
                                cx,
                            ),
                        )
                    })
                    .child(
                        self.hinted(
                            icon_button("area-fill", "icons/enlarge.svg")
                                .role(gpui::Role::Button)
                                .aria_label(tr::overlay::area::fill_title())
                                .on_click(cx.listener(|this, _, _, cx| this.fill_area(cx))),
                            "area-fill",
                            Hint::new(tr::overlay::area::fill_title())
                                .body(tr::overlay::area::fill_body()),
                            cx,
                        ),
                    )
                    .when(selected && show_lock, |bar| {
                        bar.child(divider()).child(
                            self.hinted(
                                icon_button(
                                    "area-lock",
                                    if locked {
                                        "icons/lock.svg"
                                    } else {
                                        "icons/lock-open.svg"
                                    },
                                )
                                .role(gpui::Role::Button)
                                .aria_label(if locked {
                                    tr::overlay::area::unlock_title()
                                } else {
                                    tr::overlay::area::lock_title()
                                })
                                .when(locked, |button| {
                                    button.bg(Theme::with_alpha(theme.gray_12, 0.12))
                                })
                                .when(!locked && !valid, |button| button.opacity(0.4))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_area_lock(cx))),
                                "area-lock",
                                if locked {
                                    Hint::new(tr::overlay::area::unlock_title())
                                        .body(tr::overlay::area::unlock_body())
                                } else if valid {
                                    Hint::new(tr::overlay::area::lock_title())
                                        .body(tr::overlay::area::lock_body())
                                } else {
                                    Hint::new(tr::overlay::area::lock_title())
                                        .body(tr::overlay::area::lock_needs_area())
                                },
                                cx,
                            ),
                        )
                    }),
            )
    }

    fn render_snapped_ratio(&self, crop: AreaRect, ratio: (u32, u32)) -> impl IntoElement {
        let theme = self.theme;
        div()
            .absolute()
            .left(px(crop.x))
            .top(px(crop.y))
            .w(px(crop.width))
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .h(px(18.))
                    .w(px(44.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(gpui::hsla(0., 0., 1., 0.7))
                    .bg(if theme.is_dark() {
                        gpui::hsla(0., 0., 0., 0.5)
                    } else {
                        gpui::hsla(0., 0., 1., 0.5)
                    })
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.gray_12))
                    .child(format!("{}:{}", ratio.0, ratio.1)),
            )
    }

    fn render_area_size(&self, crop: AreaRect) -> impl IntoElement {
        self.render_area_size_with_label(crop, crop.width, crop.height)
    }

    fn render_area_size_with_label(
        &self,
        anchor: AreaRect,
        width: f32,
        height: f32,
    ) -> impl IntoElement {
        const HEIGHT: f32 = 24.;
        const GAP: f32 = 8.;
        let label = if crate::text_capture::is_pending() {
            tr::text_capture::overlay_pill().to_string()
        } else {
            format!("{} × {}", width.round(), height.round())
        };
        let below = anchor.bottom() + GAP + HEIGHT <= self.display_size.1;
        let top = if below {
            anchor.bottom() + GAP
        } else {
            (anchor.bottom() - GAP - HEIGHT).max(0.)
        };
        div()
            .absolute()
            .top(px(top))
            .right(px((self.display_size.0 - anchor.right()).max(0.)))
            .h(px(HEIGHT))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .bg(gpui::hsla(0., 0., 0., 0.72))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(gpui::white())
            .child(label)
    }

    fn render_locked_badge(&self, crop: AreaRect, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .left(px(crop.x + 8.))
            .top(px(crop.y + 8.))
            .child(
                self.hinted(
                    div()
                        .id("area-locked-badge")
                        .h(px(26.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(gpui::hsla(0., 0., 0., 0.62))
                        .hover(|style| style.bg(gpui::hsla(0., 0., 0., 0.78)))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_area_lock(cx)))
                        .child(
                            svg()
                                .path("icons/lock.svg")
                                .size(px(12.))
                                .text_color(gpui::white()),
                        )
                        .child(tr::overlay::area::locked()),
                    "area-locked-badge",
                    Hint::new(tr::overlay::area::locked_title())
                        .body(tr::overlay::area::locked_body()),
                    cx,
                ),
            )
    }

    fn discard_area_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_none() {
            return;
        }
        self.select.update(cx, |select, cx| {
            if let Some(area) = &mut select.desktop_area
                && area.drag_pointer.take().is_some()
            {
                if area.screens.len() == 1 {
                    select.clear_desktop_area();
                }
                cx.notify();
            }
        });
    }

    /// Put the area back where the drag found it. False when nothing was
    /// being dragged, so Escape can go on to close the picker.
    pub fn cancel_area_drag(&mut self, cx: &mut Context<Self>) -> bool {
        // The screenshot picker closes on Escape even mid-drag, as the
        // reference does; the caller goes on to dismiss.
        if self.screenshot_aids(cx) {
            self.discard_area_drag(cx);
            return false;
        }
        let Some(drag) = self.drag.take() else {
            return false;
        };
        match drag {
            AreaDrag::Draw { previous, .. } => {
                self.crop = previous;
                self.select
                    .update(cx, |select, cx| select.set_desktop_area(None, cx));
            }
            AreaDrag::Move { start, .. } | AreaDrag::Resize { start, .. } => {
                self.crop = Some(start);
                self.select
                    .update(cx, |select, cx| select.set_desktop_area(None, cx));
            }
            AreaDrag::DesktopDraw {
                previous_local,
                previous_shared,
                ..
            } => {
                self.crop = previous_local;
                self.select.update(cx, |select, cx| {
                    select.set_desktop_area(previous_shared, cx)
                });
            }
            AreaDrag::DesktopMove {
                previous_shared, ..
            }
            | AreaDrag::DesktopResize {
                previous_shared, ..
            } => {
                self.crop = None;
                self.select.update(cx, |select, cx| {
                    select.set_desktop_area(Some(previous_shared), cx);
                });
            }
        }
        self.snap_guides.clear();
        self.area_snapped = None;
        self.sync_area_camera(cx);
        cx.notify();
        true
    }

    /// Only the display the saved lock belongs to clears it.
    fn unlock_area(&mut self) {
        self.area_locked = false;
        if stored_locked_area().is_some_and(|locked| self.area_screen.owns(&locked)) {
            store_locked_area(None);
        }
    }

    fn toggle_area_lock(&mut self, cx: &mut Context<Self>) {
        if self.area_locked {
            self.unlock_area();
        } else {
            let min = area_min_size(self.select.read(cx).recording_mode);
            let Some(crop) = self.crop.filter(|crop| crop.is_valid_for(min)) else {
                return;
            };
            self.area_locked = true;
            self.drag = None;
            self.snap_guides.clear();
            store_locked_area(Some((&self.area_screen, crop)));
            // One lock is saved: another display's lock is replaced.
            let display = self.display_id.clone();
            cx.defer(move |cx| app_windows::release_other_area_locks(&display, cx));
        }
        cx.notify();
    }

    pub fn release_area_lock(&mut self, cx: &mut Context<Self>) {
        if self.area_locked {
            self.area_locked = false;
            cx.notify();
        }
    }

    /// Keep a locked area's stored bounds in step with a toolbar change. Only
    /// the display the lock belongs to writes, so another display's overlay
    /// never takes the lock over.
    fn persist_locked_area(&self) {
        let Some(crop) = self.crop.filter(|_| self.area_locked) else {
            return;
        };
        if stored_locked_area().is_some_and(|locked| self.area_screen.owns(&locked)) {
            store_locked_area(Some((&self.area_screen, crop)));
        }
    }

    fn load_area_windows(&mut self, cx: &mut Context<Self>) {
        self.area_windows_requested = true;
        let display = self.display_id.clone();
        let scale = self.capture_scale;
        cx.spawn(async move |this, cx| {
            let windows = cx
                .background_executor()
                .spawn(async move {
                    crate::devices::list_window_targets()
                        .into_iter()
                        .filter_map(|(_, window)| HoveredWindow::from_window(&window))
                        .filter(|window| window.display_id == display)
                        .map(|window| window.bounds.scaled(1. / scale))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, _| {
                this.area_snap =
                    area_snap_rects(this.controls_work_area, &windows, this.display_size);
            })
            .ok();
        })
        .detach();
    }

    fn fit_area_to_window_at(&mut self, point: (f32, f32), cx: &mut Context<Self>) {
        // Looked up during the release, while the pointer is still where it
        // clicked: a lookup that ran later would find whatever window the
        // pointer had moved over since.
        let Some(window) = crate::devices::topmost_foreign_window_at_cursor()
            .as_ref()
            .and_then(HoveredWindow::from_window)
            .filter(|window| window.display_id == self.display_id)
        else {
            return;
        };
        let Some(mut bounds) = window
            .bounds
            .scaled(1. / self.capture_scale)
            .intersected(self.display_size)
        else {
            return;
        };
        if let Some(ratio) = self.select.read(cx).area_ratio {
            bounds = area_with_ratio(bounds, ratio_value(ratio), self.display_size);
        }
        if !bounds.is_valid_for(area_min_size(self.select.read(cx).recording_mode)) {
            return;
        }
        self.crop = Some(AreaRect {
            x: point.0,
            y: point.1,
            width: 0.,
            height: 0.,
        });
        self.reshape_area(bounds, cx);
    }

    fn area_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.recording_area || self.select.read(cx).mode != Some(TargetType::Area) {
            return false;
        }
        let key = keystroke.key.as_str();
        if self.screenshot_aids(cx)
            && !crate::scrolling_capture::picker_armed()
            && crate::capture_overlay::countdown(cx).is_none()
        {
            let drawing = matches!(self.drag, Some(AreaDrag::Draw { .. }));
            // The reference keeps growing the selection with Space held.
            if key == "space" && drawing {
                return true;
            }
            match crate::capture_overlay::picker_key(
                key,
                &keystroke.modifiers,
                self.crop.is_some(),
                drawing,
                self.drag.is_some(),
            ) {
                crate::capture_overlay::PickerKey::WindowMode => {
                    // The window picker follows the pointer from here, with
                    // no window picked in advance.
                    cx.defer(|cx| {
                        app_windows::open_target_overlays(
                            app_windows::OverlayRequest {
                                mode: TargetType::Window,
                                recording_mode: Mode::Screenshot,
                                display: None,
                                pinned_window: None,
                            },
                            cx,
                        )
                    });
                    return true;
                }
                crate::capture_overlay::PickerKey::CopyColor => {
                    if let Some(hex) = self.color_under_magnifier(cx) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(hex.clone()));
                        self.color_copied = Some((hex, Instant::now()));
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(COLOR_COPIED_SHOWN).await;
                            this.update(cx, |_, cx| cx.notify()).ok();
                        })
                        .detach();
                        repaint(window, cx);
                        return true;
                    }
                }
                crate::capture_overlay::PickerKey::MovePointer(dx, dy)
                    if crate::capture_overlay::move_pointer_by((dx, dy)) =>
                {
                    if let Some((x, y)) = self.pointer {
                        let next = (
                            (x + dx).clamp(0., self.display_size.0),
                            (y + dy).clamp(0., self.display_size.1),
                        );
                        self.pointer = Some(next);
                        if drawing {
                            self.area_mouse_move(
                                gpui::point(px(next.0), px(next.1)),
                                snap_off(&keystroke.modifiers),
                                cx,
                            );
                        }
                        repaint(window, cx);
                    }
                    return true;
                }
                _ => {}
            }
        }
        if key == "escape" && self.cancel_area_drag(cx) {
            return true;
        }
        if key == "enter" && self.drag.is_none() && self.target(cx).is_some() {
            self.start_recording(window, cx);
            return true;
        }
        let step = if keystroke.modifiers.shift { 10. } else { 1. };
        let (dx, dy) = match key {
            "left" => (-step, 0.),
            "right" => (step, 0.),
            "up" => (0., -step),
            "down" => (0., step),
            _ => return false,
        };
        if let Some(shared) = self.select.read(cx).desktop_area.clone()
            && !self.area_locked
            && self.drag.is_none()
        {
            let monitors = self.select.read(cx).desktop_monitors.clone();
            if let Some(union_bounds) = desktop_union_bounds(&monitors) {
                let scale = self.monitor_rect().map_or(1., |m| m.scale_xy().0);
                let moved =
                    desktop_move_rect(shared.bounds, (dx * scale, dy * scale), union_bounds);
                self.apply_classified_desktop_rect(moved, None, false, cx);
                return true;
            }
        }
        let Some(crop) = self
            .crop
            .filter(|_| !self.area_locked && self.drag.is_none())
        else {
            return false;
        };
        self.reshape = None;
        self.crop = Some(
            AreaRect {
                x: crop.x + dx,
                y: crop.y + dy,
                ..crop
            }
            .clamped(self.display_size),
        );
        self.sync_area_camera(cx);
        cx.notify();
        true
    }

    fn open_aspect_menu(&mut self, button: gpui::Bounds<Pixels>, cx: &mut Context<Self>) {
        self.hints.dismiss();
        self.area_snap_to_ratio = stored_area_snap_to_ratio();
        let items = self.aspect_menu_items(cx);
        self.mode_menu = None;
        self.countdown_menu = None;
        self.recording_options = None;
        self.device_menu = None;
        self.window_menu = None;
        self.aspect_menu = Some(crate::ui::MenuState::anchored(
            button.dilate(px(AREA_TOOLBAR_INSET)),
            &items,
        ));
        cx.notify();
    }

    fn aspect_menu_items(&self, cx: &App) -> Vec<crate::ui::MenuItem> {
        let area_ratio = self.select.read(cx).area_ratio;
        let mut items = area_menu_ratios(self.compact_area_toolbar(cx))
            .into_iter()
            .map(|ratio| crate::ui::MenuItem::new(area_ratio_label(ratio), area_ratio == ratio))
            .collect::<Vec<_>>();
        items.push(crate::ui::MenuItem::new(
            tr::editor::crop::snap_to_ratios(),
            self.area_snap_to_ratio,
        ));
        items
    }

    fn render_aspect_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.aspect_menu.as_ref()?;
        Some(
            crate::ui::Menu::plain(
                &self.theme,
                "overlay-aspect-menu",
                self.aspect_menu_items(cx),
                state,
            )
            .on_select(cx.listener(|this, index: &usize, _, cx| {
                this.choose_aspect(*index, cx);
            }))
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.aspect_menu = None;
                cx.notify();
            }))
            .into_any_element(),
        )
    }

    fn choose_aspect(&mut self, index: usize, cx: &mut Context<Self>) {
        self.aspect_menu = None;
        let ratios = area_menu_ratios(self.compact_area_toolbar(cx));
        if let Some(ratio) = ratios.get(index) {
            self.set_area_ratio(*ratio, cx);
        } else if index == ratios.len() {
            self.set_area_snap_to_ratio(!self.area_snap_to_ratio, cx);
        } else {
            cx.notify();
        }
    }

    fn set_area_snap_to_ratio(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.area_snap_to_ratio = enabled;
        self.area_snapped = None;
        store_area_snap_to_ratio(enabled);
        cx.notify();
    }

    fn displayed_crop(&mut self, window: &Window) -> Option<AreaRect> {
        let crop = self.crop?;
        let Some((from, started)) = self.reshape else {
            return Some(crop);
        };
        let t = started.elapsed().as_secs_f32() / AREA_RESHAPE.as_secs_f32();
        if t >= 1. {
            self.reshape = None;
            return Some(crop);
        }
        window.request_animation_frame();
        Some(area_between(from, crop, t))
    }

    fn reshape_area(&mut self, to: AreaRect, cx: &mut Context<Self>) {
        self.set_area_reshape(to);
        self.sync_area_camera(cx);
        cx.notify();
    }

    fn set_area_reshape(&mut self, to: AreaRect) {
        let from = match (self.crop, self.reshape) {
            (Some(crop), Some((from, started))) => area_between(
                from,
                crop,
                started.elapsed().as_secs_f32() / AREA_RESHAPE.as_secs_f32(),
            ),
            (Some(crop), None) => crop,
            (None, _) => area_fill(self.display_size, None),
        };
        self.reshape = Some((from, Instant::now()));
        self.crop = Some(to.clamped(self.display_size));
        self.area_snapped = None;
        self.persist_locked_area();
    }

    pub(crate) fn reshape_local_area_for_ratio(
        &mut self,
        ratio: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) {
        if self.recording_area {
            return;
        }
        self.area_snapped = None;
        if let (Some(ratio), Some(crop)) = (ratio, self.crop) {
            self.set_area_reshape(area_with_ratio(crop, ratio_value(ratio), self.display_size));
        }
        cx.notify();
    }

    fn fill_area(&mut self, cx: &mut Context<Self>) {
        self.select
            .update(cx, |select, cx| select.set_desktop_area(None, cx));
        let to = area_fill(
            self.display_size,
            self.active_area_ratio(cx).map(ratio_value),
        );
        self.reshape_area(to, cx);
    }

    fn reset_area(&mut self, cx: &mut Context<Self>) {
        if self.area_locked {
            self.unlock_area();
        }
        self.select
            .update(cx, |select, cx| select.set_desktop_area(None, cx));
        self.reshape = None;
        self.crop = None;
        self.area_snapped = None;
        self.sync_area_camera(cx);
        cx.notify();
    }

    /// Locks drawn and resized areas to `ratio`, reshapes existing selections
    /// around their centres, and remembers the choice for the next picker.
    fn set_area_ratio(&mut self, ratio: Option<(u32, u32)>, cx: &mut Context<Self>) {
        self.select.update(cx, |select, cx| {
            select.area_ratio = ratio;
            cx.notify();
        });
        self.area_snapped = None;
        store_area_ratio(ratio);
        app_windows::reshape_other_area_selections(&self.display_id, ratio, cx);
        if let (Some(ratio), Some(shared)) = (ratio, self.select.read(cx).desktop_area.clone()) {
            let monitors = self.select.read(cx).desktop_monitors.clone();
            if let Some(union_bounds) = desktop_union_bounds(&monitors) {
                let reshaped =
                    desktop_area_with_ratio(shared.bounds, ratio_value(ratio), union_bounds);
                self.apply_classified_desktop_rect(reshaped, None, false, cx);
                return;
            }
        }
        if let (Some(ratio), Some(crop)) = (ratio, self.crop) {
            self.reshape_area(
                area_with_ratio(crop, ratio_value(ratio), self.display_size),
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// The controls cluster, placed against the crop the way `controlsStyle`
    /// places it: below when it fits, above when it does not, inside the crop
    /// otherwise.
    fn render_area_controls(
        &self,
        crop: Option<AreaRect>,
        valid: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let crop = crop.unwrap_or(AreaRect {
            x: 0.,
            y: 0.,
            width: 0.,
            height: 0.,
        });
        let min = area_min_size(self.select.read(cx).recording_mode);
        let available = self.controls_work_area.clamped(self.display_size);
        let cluster_height = CLUSTER_HEIGHT
            + if self.select.read(cx).recording_mode == Mode::Screenshot {
                0.
            } else {
                78. + SYSTEM_AUDIO_ROW_HEIGHT
            };
        let (x, y) = area_controls_position(crop, available, cluster_height);

        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(CLUSTER_WIDTH))
            .flex()
            .flex_col()
            .items_center()
            .when(valid, |this| {
                this.child(self.render_controls_cluster(self.target(cx), false, cx))
            })
            .when(!valid, |this| {
                // `Minimum size is 150 x 150` / `W x H is too small`.
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .items_center()
                        .p(px(10.))
                        .my(px(8.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(self.theme.red_4)
                        .bg(self.theme.red_2)
                        .text_size(px(14.))
                        .text_color(self.theme.gray_12)
                        .child(tr::overlay::area::minimum_size(min as u32, min as u32))
                        .child(div().text_size(px(11.)).child(tr::overlay::area::too_small(
                            crop.width.round(),
                            crop.height.round(),
                        ))),
                )
            })
    }

    /// The picker's panels: Regular glass over the desktop beneath.
    fn glass_surface(&self) -> gpui::Div {
        crate::ui::glass::pane_over(
            crate::ui::glass::GlassKind::Regular,
            self.theme.is_dark(),
            16.,
            &self.backdrop,
        )
    }

    /// A round Clear glass button, for controls floating on a panel.
    fn glass_button(&self, size: f32) -> gpui::Div {
        crate::ui::glass::pane_over(
            crate::ui::glass::GlassKind::Clear,
            self.theme.is_dark(),
            size / 2.,
            &self.backdrop,
        )
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .justify_center()
        .items_center()
    }

    /// `RecordingControls`: the close button, the gradient start pill with its
    /// mode line and caret, and the pre-recording settings button.
    fn render_controls_cluster(
        &self,
        target: Option<ScreenCaptureTarget>,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let mode = self.recording_mode(cx);
        let audio_only = target
            .as_ref()
            .is_some_and(ScreenCaptureTarget::is_audio_only);
        let disabled = disabled || target.is_none();

        let system_audio = self.shows_system_audio(cx);
        // The start row's cog: the screenshot timer, or the recording
        // settings when there is no system audio row to carry its own cog.
        let cog = if mode == Mode::Screenshot {
            crate::capture_overlay::self_timer_supported()
        } else {
            !system_audio
        };
        let measured = self.recording_options_cog.clone();

        // `flex flex-col gap-2.5 items-stretch my-2.5 w-104`.
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .items_stretch()
            .my(px(10.))
            .w(px(CLUSTER_WIDTH))
            // The cluster sits on top of the area overlay's drawing surface;
            // without this a click on Start would also start a new crop.
            .occlude()
            .child(
                self.glass_surface().p(px(12.)).child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(10.))
                        .items_center()
                        .child(self.render_close_button(cx))
                        .child(self.render_start_button(target, disabled, mode, cog, cx))
                        .when(cog, |row| {
                            row.child(
                                self.hinted(
                                    self.glass_button(36.)
                                        .id("overlay-countdown")
                                        .role(gpui::Role::Button)
                                        .aria_label(if mode == Mode::Screenshot {
                                            tr::capture_overlay::timer::hint_title()
                                        } else {
                                            tr::recording_options::more()
                                        }),
                                    "overlay-countdown",
                                    if mode == Mode::Screenshot {
                                        Hint::new(tr::capture_overlay::timer::hint_title())
                                            .body(tr::capture_overlay::timer::hint_body())
                                    } else {
                                        Hint::new(tr::overlay::countdown_title())
                                            .body(tr::overlay::countdown_body())
                                    },
                                    cx,
                                )
                                .relative()
                                .child(
                                    svg()
                                        .path(if mode == Mode::Screenshot {
                                            "icons/timer.svg"
                                        } else {
                                            "icons/gear.svg"
                                        })
                                        .size(px(20.))
                                        .text_color(theme.gray_12),
                                )
                                .when(mode != Mode::Screenshot, |button| {
                                    button.child(
                                        gpui::canvas(
                                            move |bounds, _, _| measured.set(Some(bounds)),
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full(),
                                    )
                                })
                                .hover(|style| style.opacity(0.8))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(
                                    move |this, event: &gpui::ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if mode != Mode::Screenshot {
                                            this.toggle_recording_options(cx);
                                            return;
                                        }
                                        let items = this.countdown_menu_items(cx);
                                        this.mode_menu = None;
                                        this.device_menu = None;
                                        this.aspect_menu = None;
                                        this.window_menu = None;
                                        this.countdown_menu = Some(crate::ui::MenuState::new(
                                            event.position(),
                                            &items,
                                        ));
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                ),
            )
            .when(mode != Mode::Screenshot, |cluster| {
                cluster.child(
                    self.glass_surface().p(px(12.)).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .w_full()
                            .child(div().flex().gap(px(8.)).w_full().map(|row| {
                                if audio_only {
                                    row.child(self.render_device_control(false, cx))
                                } else {
                                    row.child(self.render_device_control(true, cx))
                                        .child(self.render_device_control(false, cx))
                                }
                            }))
                            .when(system_audio, |column| {
                                column.child(self.render_system_audio_control(cx))
                            }),
                    ),
                )
            })
    }

    /// The record modes show the system audio row for every target but
    /// Camera Only, which never records system audio.
    fn shows_system_audio(&self, cx: &App) -> bool {
        self.recording_mode(cx) != Mode::Screenshot
            && self.select.read(cx).mode != Some(TargetType::CameraOnly)
    }

    /// `size-9 rounded-full bg-gray-12` with the inverted X glyph.
    /// `element` with `hint` beside it while the pointer rests on it.
    fn hinted<E>(&self, element: E, id: &'static str, hint: Hint, cx: &mut Context<Self>) -> E
    where
        E: gpui::StatefulInteractiveElement + gpui::ParentElement,
    {
        element
            .child(self.hints.anchor(id, hint))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.hints.hover(id, *hovered, cx, |this| &mut this.hints);
            }))
    }

    fn render_close_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        div()
            .rounded_full()
            .bg(Theme::with_alpha(theme.gray_12, 0.085))
            .size(px(36.))
            .flex_shrink_0()
            .flex()
            .justify_center()
            .items_center()
            .id("overlay-close")
            .role(gpui::Role::Button)
            .aria_label(tr::common::cancel())
            .cursor_pointer()
            .hover(move |style| style.bg(Theme::with_alpha(theme.gray_12, 0.15)))
            .active(move |style| style.bg(Theme::with_alpha(theme.gray_12, 0.21)))
            .child(
                svg()
                    .path("icons/x.svg")
                    .size(px(14.))
                    .text_color(theme.gray_12),
            )
            .on_click(cx.listener(|this, _, _window, cx| {
                cx.stop_propagation();
                this.dismiss(cx);
            }))
    }

    fn render_start_button(
        &self,
        target: Option<ScreenCaptureTarget>,
        disabled: bool,
        mode: Mode,
        beside_cog: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let needs_sign_in = self.needs_sign_in(mode, cx);
        let fixed_mode = target
            .as_ref()
            .is_some_and(ScreenCaptureTarget::is_audio_only);
        let label = match mode {
            Mode::Screenshot => tr::overlay::start::take_screenshot(),
            _ if needs_sign_in => tr::overlay::start::sign_in(),
            _ => tr::overlay::start::start_recording(),
        };
        let icon = if needs_sign_in {
            "icons/user-round.svg"
        } else {
            mode.icon()
        };
        let mode_label = match mode {
            Mode::Instant if needs_sign_in => Some(tr::overlay::start::instant_sign_in()),
            Mode::Instant => Some(tr::overlay::start::instant()),
            Mode::Studio => Some(tr::overlay::start::studio()),
            Mode::Screenshot => None,
        };
        div()
            .id("overlay-start")
            .relative()
            .child(self.hints.keep_clear("overlay-start"))
            .flex()
            .flex_1()
            .min_w_0()
            // Without the cog beside it the pill takes the row.
            .when(beside_cog, |this| this.max_w(px(288.)))
            .overflow_hidden()
            .flex_row()
            .h(px(44.))
            .rounded_full()
            .text_color(gpui::white())
            .bg(crate::ui::start_pill::fill(&theme))
            .child(
                div()
                    .id("overlay-start-action")
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .when_some(mode_label, |action, description| {
                        action.aria_description(description)
                    })
                    .flex()
                    .when(mode == Mode::Screenshot, |action| {
                        action.justify_center().pr(px(8.))
                    })
                    .flex_1()
                    .items_center()
                    .py(px(4.))
                    .pl(px(16.))
                    .min_w_0()
                    // The pill's `overflow-hidden rounded-full` clips these
                    // fills in the Tauri app; gpui masks are rectangles, so
                    // the halves round their own outer caps (h-11 -> 22px) or
                    // they paint square corners past the pill onto the glass
                    // card behind it.
                    .rounded_l(px(22.))
                    .when(fixed_mode, |this| this.rounded_r(px(22.)).pr(px(16.)))
                    // `opacity-60 cursor-not-allowed hover:bg-transparent`.
                    .when(disabled, |this| this.opacity(0.6))
                    .when(!disabled, |this| {
                        this.cursor_pointer()
                            .hover(|style| style.bg(crate::ui::start_pill::hover()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_recording(window, cx);
                            }))
                    })
                    .child(
                        svg()
                            .path(icon)
                            .size(px(16.))
                            .flex_shrink_0()
                            .text_color(gpui::white()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .ml(px(12.))
                            .mr(px(8.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(label),
                            )
                            .when_some(mode_label, |text, description| {
                                text.child(
                                    div()
                                        .mt(px(-2.))
                                        .text_size(px(11.))
                                        .whitespace_nowrap()
                                        .truncate()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(gpui::white())
                                        .child(description),
                                )
                            }),
                    ),
            )
            .when(!fixed_mode, |this| {
                this.child(
                    self.hinted(
                        div()
                            .id("overlay-mode-picker")
                            .role(gpui::Role::Button)
                            .aria_label(tr::overlay::mode_title()),
                        "overlay-mode-picker",
                        Hint::new(tr::overlay::mode_title()).body(tr::overlay::mode_body()),
                        cx,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            if crate::session::RecordingSession::global(cx)
                                .read(cx)
                                .editor_recording_target()
                                .is_some()
                            {
                                return;
                            }
                            let current = this.select.read(cx).recording_mode;
                            this.device_menu = None;
                            this.countdown_menu = None;
                            this.recording_options = None;
                            this.aspect_menu = None;
                            this.window_menu = None;
                            this.mode_menu = Some(crate::ui::MenuState::new(
                                event.position,
                                &mode_menu_items(current),
                            ));
                            cx.notify();
                        }),
                    )
                    .flex()
                    .items_center()
                    .pl(px(10.))
                    .pr(px(12.))
                    .py(px(6.))
                    // The right cap of the pill, for the same reason the
                    // leading half takes `rounded_l`: its `bg-white/5` panel
                    // otherwise pokes square corners past `rounded-full`.
                    .rounded_r(px(22.))
                    .border_l_1()
                    .border_color(crate::ui::start_pill::divider())
                    .bg(crate::ui::start_pill::caret_fill())
                    .cursor_pointer()
                    .hover(|style| style.bg(crate::ui::start_pill::hover()))
                    .child(
                        svg()
                            .path(crate::ui::start_pill::CARET_ICON)
                            .w(px(crate::ui::start_pill::CARET_WIDTH))
                            .h(px(crate::ui::start_pill::CARET_HEIGHT))
                            .text_color(gpui::white()),
                    ),
                )
            })
    }
}

/// Area interaction: which part of the selection a point grabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AreaZone {
    Handle(AreaHandle),
    Inside,
}

impl OverlayWindow {
    fn apply_classified_desktop_rect(
        &mut self,
        raw_rect: AreaRect,
        pointer: Option<(f32, f32)>,
        dragging: bool,
        cx: &mut Context<Self>,
    ) {
        self.area_camera_pending = true;
        let monitors = self.select.read(cx).desktop_monitors.clone();
        match classify_desktop_selection(raw_rect, &monitors) {
            DesktopSelectionKind::MultiMonitor { bounds, screens } => {
                let controls_display =
                    choose_controls_display(pointer, bounds, &screens, &monitors);
                self.crop = None;
                self.snap_guides.clear();
                self.area_snapped = None;
                self.select.update(cx, |select, cx| {
                    select.set_desktop_area(
                        Some(SharedDesktopArea {
                            bounds,
                            screens,
                            controls_display,
                            drag_pointer: pointer.filter(|_| dragging),
                            recording: false,
                            snapped_ratio: None,
                        }),
                        cx,
                    );
                });
            }
            DesktopSelectionKind::SingleMonitor {
                display_id,
                local_rect,
            } => {
                if dragging
                    && display_id != self.display_id
                    && let Some(destination) = monitors.iter().find(|m| m.display_id == display_id)
                {
                    self.crop = None;
                    self.select.update(cx, |select, cx| {
                        select.set_desktop_area(
                            Some(SharedDesktopArea {
                                bounds: local_rect_to_desktop_physical(local_rect, destination),
                                screens: vec![display_id.clone()],
                                controls_display: display_id,
                                drag_pointer: pointer,
                                recording: false,
                                snapped_ratio: None,
                            }),
                            cx,
                        );
                    });
                    return;
                }
                self.select
                    .update(cx, |select, cx| select.set_desktop_area(None, cx));
                if display_id == self.display_id {
                    self.crop = Some(local_rect.clamped(self.display_size));
                } else {
                    self.crop = None;
                    if !dragging {
                        cx.defer(move |cx| {
                            app_windows::seed_area_selection(Some(display_id), local_rect, cx);
                        });
                    }
                }
            }
            DesktopSelectionKind::Empty => {
                self.crop = None;
                self.select
                    .update(cx, |select, cx| select.set_desktop_area(None, cx));
            }
        }
    }

    fn area_hover_at(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hover = (self.drag.is_none() && !self.area_locked && !self.recording_area)
            .then(|| {
                let point = (f32::from(position.x), f32::from(position.y));
                if let Some(shared) = self.select.read(cx).desktop_area.as_ref()
                    && let Some(monitor) = self.monitor_rect()
                {
                    let desktop_point = local_to_desktop_physical(point, &monitor);
                    let grab_px = AREA_HANDLE_GRAB * monitor.scale_xy().0.max(monitor.scale_xy().1);
                    return desktop_area_zone_at(desktop_point, shared.bounds, grab_px);
                }
                self.area_zone_at(point)
            })
            .flatten();
        if hover != self.area_hover {
            self.area_hover = hover;
            repaint(window, cx);
        }
    }

    fn area_zone_at(&self, point: (f32, f32)) -> Option<AreaZone> {
        let crop = self.crop?;
        let (x, y) = point;
        let near_left = (x - crop.x).abs() <= AREA_HANDLE_GRAB;
        let near_right = (x - crop.right()).abs() <= AREA_HANDLE_GRAB;
        let near_top = (y - crop.y).abs() <= AREA_HANDLE_GRAB;
        let near_bottom = (y - crop.bottom()).abs() <= AREA_HANDLE_GRAB;
        let within_x = x >= crop.x - AREA_HANDLE_GRAB && x <= crop.right() + AREA_HANDLE_GRAB;
        let within_y = y >= crop.y - AREA_HANDLE_GRAB && y <= crop.bottom() + AREA_HANDLE_GRAB;

        let handle = match (near_left, near_right, near_top, near_bottom) {
            (true, _, true, _) => Some(AreaHandle::NorthWest),
            (_, true, true, _) => Some(AreaHandle::NorthEast),
            (true, _, _, true) => Some(AreaHandle::SouthWest),
            (_, true, _, true) => Some(AreaHandle::SouthEast),
            (true, _, _, _) if within_y => Some(AreaHandle::West),
            (_, true, _, _) if within_y => Some(AreaHandle::East),
            (_, _, true, _) if within_x => Some(AreaHandle::North),
            (_, _, _, true) if within_x => Some(AreaHandle::South),
            _ => None,
        };

        if let Some(handle) = handle {
            return Some(AreaZone::Handle(handle));
        }
        (x > crop.x && x < crop.right() && y > crop.y && y < crop.bottom())
            .then_some(AreaZone::Inside)
    }

    fn area_mouse_down(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        tracing::debug!(?position, locked = self.area_locked, "area mouse down");
        if self.recording_area {
            return;
        }
        if self.area_locked {
            self.aspect_menu = None;
            cx.notify();
            return;
        }
        let point = (f32::from(position.x), f32::from(position.y));
        self.axis_lock = None;
        self.snap_guides.clear();
        // Another display's overlay may have flipped it since this one opened.
        self.area_snap_to_ratio = stored_area_snap_to_ratio();
        // Mid-reshape, `crop` is where the selection is going, not where it
        // is drawn; a grab has to land on what the user sees.
        if let (Some(crop), Some((from, started))) = (self.crop, self.reshape.take()) {
            self.crop = Some(area_between(
                from,
                crop,
                started.elapsed().as_secs_f32() / AREA_RESHAPE.as_secs_f32(),
            ));
        }
        self.aspect_menu = None;
        self.hud_press(None);

        if self.desktop_area_enabled(cx)
            && let Some(shared) = self.select.read(cx).desktop_area.clone()
            && let Some(monitor) = self.monitor_rect()
        {
            let desktop_point = local_to_desktop_physical(point, &monitor);
            let grab_px = AREA_HANDLE_GRAB * monitor.scale_xy().0.max(monitor.scale_xy().1);
            self.drag = match desktop_area_zone_at(desktop_point, shared.bounds, grab_px) {
                Some(AreaZone::Handle(handle)) => Some(AreaDrag::DesktopResize {
                    handle,
                    start: shared.bounds,
                    previous_shared: shared,
                }),
                Some(AreaZone::Inside) => Some(AreaDrag::DesktopMove {
                    grab: desktop_point,
                    start: shared.bounds,
                    previous_shared: shared,
                }),
                None => {
                    let previous_local = self.crop.replace(AreaRect {
                        x: point.0,
                        y: point.1,
                        width: 0.,
                        height: 0.,
                    });
                    self.area_snapped = None;
                    self.select
                        .update(cx, |select, cx| select.set_desktop_area(None, cx));
                    self.axis_lock =
                        (self.screenshot_aids(cx) && self.pointer_modifiers.shift).then_some(point);
                    Some(AreaDrag::DesktopDraw {
                        anchor: desktop_point,
                        previous_local,
                        previous_shared: Some(shared),
                    })
                }
            };
            self.sync_area_camera(cx);
            cx.notify();
            return;
        }

        self.drag = match self.area_zone_at(point) {
            Some(AreaZone::Handle(handle)) => Some(AreaDrag::Resize {
                handle,
                start: self.crop.unwrap_or(AreaRect {
                    x: point.0,
                    y: point.1,
                    width: 0.,
                    height: 0.,
                }),
            }),
            Some(AreaZone::Inside) => Some(AreaDrag::Move {
                grab: point,
                start: self.crop.unwrap(),
            }),
            None => {
                // A press outside the selection starts a fresh one, the way the
                // Cropper's full-screen "Start selection" button does.
                // Under the Quick Capture bar a click on the dim takes the
                // window under it, so the selection only goes once it drags.
                let previous = if self.all_in_one_shown(cx) {
                    self.hud_press(Some(point));
                    self.crop
                } else {
                    self.crop.replace(AreaRect {
                        x: point.0,
                        y: point.1,
                        width: 0.,
                        height: 0.,
                    })
                };
                self.area_snapped = None;
                // ⇧ held from the start keeps one axis at the start point.
                self.axis_lock = (self.screenshot_aids(cx) && self.pointer_modifiers.shift)
                    .then_some(point);
                Some(AreaDrag::Draw {
                    anchor: point,
                    previous,
                })
            }
        };
        self.sync_area_camera(cx);
        self.drag_generation = self.drag_generation.wrapping_add(1);
        if self.picks_with_crosshair(cx) {
            self.watch_for_release(self.drag_generation, cx);
        }
        cx.notify();
    }

    /// A release the overlay never hears about (seen with other apps'
    /// windows under the picker) would leave the drag stuck: when the
    /// window server says the button is up and the drag is still going, it
    /// ends where the pointer last was.
    ///
    /// A pointer carried onto another display may send this window no
    /// events, so the drag also follows it from the window server, held to
    /// this display one axis at a time; [`Self::drag_beyond_display`] takes
    /// the events that do arrive.
    fn watch_for_release(&mut self, generation: u64, cx: &mut Context<Self>) {
        // Only a drag the button is really holding: the picker probe drags
        // with the button up.
        if crate::capture_overlay::primary_button_down() != Some(true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut followed = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let Ok(dragging) = this.read_with(cx, |this, _| {
                    this.drag.is_some() && this.drag_generation == generation
                }) else {
                    return;
                };
                if !dragging {
                    return;
                }
                if crate::capture_overlay::primary_button_down() != Some(false) {
                    let off = this
                        .read_with(cx, |this, _| this.pointer_off_display())
                        .ok()
                        .flatten();
                    if let Some(point) = off.filter(|point| followed != Some(*point)) {
                        followed = Some(point);
                        this.update(cx, |this, cx| {
                            let free = snap_off(&this.pointer_modifiers);
                            this.area_mouse_move(gpui::point(px(point.0), px(point.1)), free, cx);
                        })
                        .ok();
                    } else if off.is_none() {
                        followed = None;
                    }
                    continue;
                }
                // Give a release already on its way a frame to arrive.
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                this.update(cx, |this, cx| {
                    if this.drag.is_some()
                        && this.drag_generation == generation
                        && crate::capture_overlay::primary_button_down() == Some(false)
                        && let Some(pointer) = this.pointer_off_display().or(this.pointer)
                    {
                        tracing::info!("the release never arrived; ending the drag");
                        this.area_mouse_up(gpui::point(px(pointer.0), px(pointer.1)), false, cx);
                    }
                })
                .ok();
                return;
            }
        })
        .detach();
    }

    /// Where the pointer is, held to this display, while it is on another.
    fn pointer_off_display(&self) -> Option<(f32, f32)> {
        crate::capture_overlay::pointer_off_display(
            self.display_origin?,
            self.display_size,
            f64::from(self.capture_scale),
        )
    }

    fn snap_free_area_to_ratio(
        &self,
        rect: AreaRect,
        anchor: (f32, f32),
        guides: Vec<SnapGuide>,
        free: bool,
        snapped: &mut Option<(u32, u32)>,
    ) -> (AreaRect, Vec<SnapGuide>) {
        if free || !self.area_snap_to_ratio {
            return (rect, guides);
        }
        let held_x = guides
            .iter()
            .any(|guide| matches!(guide.axis, GuideAxis::V));
        let held_y = guides
            .iter()
            .any(|guide| matches!(guide.axis, GuideAxis::H));
        match snap_area_to_ratio(
            rect,
            anchor,
            self.display_size,
            held_x,
            held_y,
            self.pixels_per_point(),
        ) {
            Some((rect, ratio)) => {
                *snapped = Some(ratio);
                (rect, guides)
            }
            None => (rect, guides),
        }
    }

    fn area_mouse_move(&mut self, position: Point<Pixels>, free: bool, cx: &mut Context<Self>) {
        self.update_area_drag(position, free, true, cx);
    }

    fn update_area_drag(
        &mut self,
        position: Point<Pixels>,
        free: bool,
        dragging: bool,
        cx: &mut Context<Self>,
    ) {
        if self.recording_area {
            return;
        }
        if matches!(self.drag, Some(AreaDrag::Draw { .. })) {
            if self.hud_holds_click((f32::from(position.x), f32::from(position.y))) {
                return;
            }
            self.hud_claim(cx);
        }
        let raw_x = f32::from(position.x);
        let raw_y = f32::from(position.y);
        let outside_self =
            raw_x < 0. || raw_x > self.display_size.0 || raw_y < 0. || raw_y > self.display_size.1;

        if self.desktop_area_enabled(cx)
            && let Some(monitor) = self.monitor_rect()
        {
            let monitors = self.select.read(cx).desktop_monitors.clone();
            if let Some(union_bounds) = desktop_union_bounds(&monitors) {
                let desktop_point = local_to_desktop_physical((raw_x, raw_y), &monitor);
                let ratio = self.active_area_ratio(cx).map(ratio_value);
                let draw = |anchor: (f32, f32)| {
                    let point = self.axis_lock.map_or(desktop_point, |from| {
                        local_to_desktop_physical(
                            crate::capture_overlay::axis_locked(from, (raw_x, raw_y)),
                            &monitor,
                        )
                    });
                    if self.pointer_modifiers.alt && ratio.is_none() && self.screenshot_aids(cx) {
                        let (x, y, width, height) = crate::capture_overlay::centred_rect(
                            (anchor.0 - union_bounds.x, anchor.1 - union_bounds.y),
                            (point.0 - union_bounds.x, point.1 - union_bounds.y),
                            (union_bounds.width, union_bounds.height),
                        );
                        AreaRect {
                            x: x + union_bounds.x,
                            y: y + union_bounds.y,
                            width,
                            height,
                        }
                    } else {
                        desktop_draw_rect(anchor, point, ratio, union_bounds)
                    }
                };
                let desktop_rect = match &self.drag {
                    Some(AreaDrag::DesktopDraw { anchor, .. }) => Some(draw(*anchor)),
                    Some(AreaDrag::DesktopMove { grab, start, .. }) => Some(desktop_move_rect(
                        *start,
                        (desktop_point.0 - grab.0, desktop_point.1 - grab.1),
                        union_bounds,
                    )),
                    Some(AreaDrag::DesktopResize { handle, start, .. }) => Some(
                        desktop_resize_rect(*handle, *start, desktop_point, ratio, union_bounds),
                    ),
                    Some(AreaDrag::Draw { anchor, .. })
                        if outside_self
                            || self.select.read(cx).desktop_area.is_some()
                            || (self.pointer_modifiers.alt
                                && ratio.is_none()
                                && self.screenshot_aids(cx)) =>
                    {
                        Some(draw(local_to_desktop_physical(*anchor, &monitor)))
                    }
                    Some(AreaDrag::Move { grab, start })
                        if self.select.read(cx).desktop_area.is_some()
                            || start.x + (raw_x - grab.0) < 0.
                            || start.x + (raw_x - grab.0) + start.width > self.display_size.0
                            || start.y + (raw_y - grab.1) < 0.
                            || start.y + (raw_y - grab.1) + start.height > self.display_size.1 =>
                    {
                        let desktop_start = local_rect_to_desktop_physical(*start, &monitor);
                        let desktop_grab = local_to_desktop_physical(*grab, &monitor);
                        Some(desktop_move_rect(
                            desktop_start,
                            (
                                desktop_point.0 - desktop_grab.0,
                                desktop_point.1 - desktop_grab.1,
                            ),
                            union_bounds,
                        ))
                    }
                    Some(AreaDrag::Resize { handle, start })
                        if outside_self || self.select.read(cx).desktop_area.is_some() =>
                    {
                        let desktop_start = local_rect_to_desktop_physical(*start, &monitor);
                        Some(desktop_resize_rect(
                            *handle,
                            desktop_start,
                            desktop_point,
                            ratio,
                            union_bounds,
                        ))
                    }
                    _ => None,
                };

                if let Some(desktop_rect) = desktop_rect {
                    self.apply_classified_desktop_rect(
                        desktop_rect,
                        Some(desktop_point),
                        dragging,
                        cx,
                    );
                    cx.notify();
                    return;
                }
            }
        }

        let x = raw_x.clamp(0., self.display_size.0);
        let y = raw_y.clamp(0., self.display_size.1);
        let Some(drag) = &self.drag else { return };
        let (x, y) = match (drag, self.axis_lock) {
            (AreaDrag::Draw { .. }, Some(from)) => {
                crate::capture_overlay::axis_locked(from, (x, y))
            }
            _ => (x, y),
        };
        // A snap moves the corner up to `SNAP_PX`: on a tiny screenshot
        // selection that is most of it, so it draws exactly as dragged.
        let free = free
            || matches!(drag, AreaDrag::Draw { anchor, .. }
                if self.screenshot_aids(cx)
                    && !screenshot_selection_snaps((x - anchor.0).abs(), (y - anchor.1).abs()));

        if self.pointer_modifiers.alt
            && self.active_area_ratio(cx).is_none()
            && self.screenshot_aids(cx)
            && let AreaDrag::Draw { anchor, .. } = drag
        {
            let (left, top, width, height) =
                crate::capture_overlay::centred_rect(*anchor, (x, y), self.display_size);
            self.crop = Some(AreaRect {
                x: left,
                y: top,
                width,
                height,
            });
            self.snap_guides.clear();
            self.area_snapped = None;
            self.area_camera_pending = true;
            cx.notify();
            return;
        }
        let ratio = self.active_area_ratio(cx).map(ratio_value);
        let moving = matches!(drag, AreaDrag::Move { .. });
        let mut snapped = None;
        let (next, guides) = match (drag, ratio) {
            (AreaDrag::Draw { anchor, .. }, Some(ratio)) => (
                area_from_anchor_with_ratio(*anchor, (x, y), ratio, self.display_size),
                Vec::new(),
            ),
            (AreaDrag::Resize { handle, start }, Some(ratio)) => (
                if handle.east() != handle.west() && handle.north() != handle.south() {
                    let anchor = (
                        if handle.west() {
                            start.right()
                        } else {
                            start.x
                        },
                        if handle.north() {
                            start.bottom()
                        } else {
                            start.y
                        },
                    );
                    area_from_anchor_with_ratio(anchor, (x, y), ratio, self.display_size)
                } else {
                    area_edge_resize_with_ratio(*handle, *start, (x, y), ratio, self.display_size)
                },
                Vec::new(),
            ),
            (AreaDrag::Draw { anchor, .. }, None) => {
                let ((x, y), guides) = if free {
                    ((x, y), Vec::new())
                } else {
                    snap_area_point((x, y), self.display_size, &self.area_snap)
                };
                let rect = AreaRect {
                    x: anchor.0.min(x),
                    y: anchor.1.min(y),
                    width: (x - anchor.0).abs(),
                    height: (y - anchor.1).abs(),
                };
                self.snap_free_area_to_ratio(rect, *anchor, guides, free, &mut snapped)
            }
            (AreaDrag::Move { grab, start }, _) => {
                let moved = AreaRect {
                    x: start.x + (x - grab.0),
                    y: start.y + (y - grab.1),
                    ..*start
                };
                if free {
                    (moved.clamped(self.display_size), Vec::new())
                } else {
                    snap_area_rect(moved, self.display_size, &self.area_snap)
                }
            }
            (AreaDrag::Resize { handle, start }, None) => {
                let ((x, y), guides) = if free {
                    ((x, y), Vec::new())
                } else {
                    snap_resize_point(
                        (x, y),
                        self.display_size,
                        &self.area_snap,
                        handle.east() || handle.west(),
                        handle.north() || handle.south(),
                    )
                };
                let mut left = start.x;
                let mut top = start.y;
                let mut right = start.right();
                let mut bottom = start.bottom();
                if handle.west() {
                    left = x;
                }
                if handle.east() {
                    right = x;
                }
                if handle.north() {
                    top = y;
                }
                if handle.south() {
                    bottom = y;
                }
                let rect = AreaRect {
                    x: left.min(right),
                    y: top.min(bottom),
                    width: (right - left).abs(),
                    height: (bottom - top).abs(),
                };
                if handle.east() != handle.west() && handle.north() != handle.south() {
                    let anchor = (
                        if handle.west() {
                            start.right()
                        } else {
                            start.x
                        },
                        if handle.north() {
                            start.bottom()
                        } else {
                            start.y
                        },
                    );
                    self.snap_free_area_to_ratio(rect, anchor, guides, free, &mut snapped)
                } else {
                    (rect, guides)
                }
            }
            (
                AreaDrag::DesktopDraw { .. }
                | AreaDrag::DesktopMove { .. }
                | AreaDrag::DesktopResize { .. },
                _,
            ) => return,
        };

        self.crop = Some(next);
        self.snap_guides = guides;
        if !moving {
            self.area_snapped = snapped;
        }
        // Mouse events outrun the display: the camera follows on the next
        // frame, once, rather than once per event.
        self.area_camera_pending = true;
        cx.notify();
    }

    fn area_mouse_up(&mut self, position: Point<Pixels>, free: bool, cx: &mut Context<Self>) {
        tracing::debug!(?position, dragging = self.drag.is_some(), "area mouse up");
        if self.recording_area {
            return;
        }
        self.update_area_drag(position, free, false, cx);
        let Some(drag) = self.drag.take() else {
            return;
        };
        self.snap_guides.clear();
        // Measured from the pointer, not the crop: snapping can stretch a
        // stationary click into a few points of selection. The screenshot
        // picker sizes its selections below instead.
        let clicked = match &drag {
            _ if self.screenshot_aids(cx) => false,
            AreaDrag::Draw { anchor, .. } => {
                (f32::from(position.x) - anchor.0).abs() < 3.
                    && (f32::from(position.y) - anchor.1).abs() < 3.
            }
            AreaDrag::DesktopDraw { anchor, .. } => self
                .monitor_rect()
                .map(|monitor| {
                    let point = local_to_desktop_physical(
                        (f32::from(position.x), f32::from(position.y)),
                        &monitor,
                    );
                    let threshold = 3. * monitor.scale_xy().0.max(monitor.scale_xy().1);
                    (point.0 - anchor.0).abs() < threshold && (point.1 - anchor.1).abs() < threshold
                })
                .unwrap_or(false),
            _ => false,
        };

        if let Some(shared) = self.select.read(cx).desktop_area.clone() {
            if clicked || shared.bounds.width < 2. || shared.bounds.height < 2. {
                self.select
                    .update(cx, |select, cx| select.set_desktop_area(None, cx));
                if clicked {
                    self.fit_area_to_window_at((f32::from(position.x), f32::from(position.y)), cx);
                }
            }
            if matches!(drag, AreaDrag::Draw { .. } | AreaDrag::DesktopDraw { .. })
                && !clicked
                && self.select.read(cx).recording_mode == Mode::Screenshot
                && !crate::scrolling_capture::picker_armed()
                && !self.all_in_one_shown(cx)
                && let Some(target) = self.target(cx)
            {
                self.capture_screenshot(target, self.pointer_modifiers, cx);
            }
            self.axis_lock = None;
            cx.notify();
            return;
        }

        // Under the Quick Capture bar a click takes the window under it and
        // keeps the selection it had.
        if matches!(drag, AreaDrag::Draw { .. }) && self.all_in_one_shown(cx) && self.hud_click(cx)
        {
            if let AreaDrag::Draw { previous, .. } = &drag {
                self.crop = *previous;
            }
            self.area_snapped = None;
            self.axis_lock = None;
            cx.notify();
            return;
        }
        let released = (f32::from(position.x), f32::from(position.y));
        if let AreaDrag::Draw { anchor, .. } = drag
            && self.screenshot_aids(cx)
            && !self.all_in_one_shown(cx)
        {
            let scrolling = crate::scrolling_capture::picker_armed();
            let is_click = crate::capture_overlay::is_click(anchor, released);
            #[cfg(target_os = "macos")]
            if scrolling {
                crate::scrolling_capture::clear_window_pick();
            }
            let picked = if is_click && (scrolling || self.active_area_ratio(cx).is_none()) {
                self.window_under(released, cx)
            } else {
                None
            };
            match screenshot_draw_release(ScreenshotDrawContext {
                scrolling,
                is_click,
                has_area_ratio: self.active_area_ratio(cx).is_some(),
                picked: picked.as_ref(),
                display_id: &self.display_id,
                display_size: self.display_size,
                capture_scale: self.capture_scale,
                drew_enough: self.pointer_drew_enough(anchor, position, cx),
                crop: self.crop,
            }) {
                ScreenshotDrawRelease::CaptureWindow(id) => {
                    self.crop = None;
                    self.area_snapped = None;
                    self.axis_lock = None;
                    if let Some(picked) = picked {
                        self.select
                            .update(cx, |select, cx| select.set_pinned(picked, cx));
                    }
                    let modifiers = self.pointer_modifiers;
                    self.capture_screenshot(ScreenCaptureTarget::Window { id }, modifiers, cx);
                    cx.notify();
                    return;
                }
                ScreenshotDrawRelease::SelectArea(bounds) => {
                    #[cfg(target_os = "macos")]
                    if scrolling && let Some(window) = &picked {
                        crate::scrolling_capture::pick_window(
                            &self.display_id,
                            released,
                            &window.id,
                        );
                    }
                    self.area_snapped = None;
                    self.axis_lock = None;
                    self.crop = Some(AreaRect {
                        x: released.0,
                        y: released.1,
                        width: 0.,
                        height: 0.,
                    });
                    self.reshape_area(bounds, cx);
                    return;
                }
                ScreenshotDrawRelease::StayArmed => {
                    self.crop = None;
                    self.area_snapped = None;
                    self.axis_lock = None;
                    cx.notify();
                    return;
                }
                ScreenshotDrawRelease::Dismiss => {
                    self.crop = None;
                    self.area_snapped = None;
                    self.axis_lock = None;
                    self.dismiss(cx);
                    cx.notify();
                    return;
                }
                ScreenshotDrawRelease::KeepSelection => {}
            }
        }
        self.axis_lock = None;
        if let Some(crop) = self.crop {
            // A click with no drag is not a selection: it fits the area to
            // the window under it instead.
            let collapsed = self.all_in_one_shown(cx)
                && crate::all_in_one::usable_selection(crop).is_none();
            if clicked || collapsed || crop.width < 2. || crop.height < 2. {
                self.crop = None;
                self.area_snapped = None;
                if clicked {
                    self.fit_area_to_window_at((f32::from(position.x), f32::from(position.y)), cx);
                }
            } else {
                self.crop = Some(crop.clamped(self.display_size));
            }
        }
        self.sync_area_camera(cx);
        if matches!(drag, AreaDrag::Draw { .. } | AreaDrag::DesktopDraw { .. })
            && !clicked
            && self.select.read(cx).recording_mode == Mode::Screenshot
            && !crate::scrolling_capture::picker_armed()
            && !self.all_in_one_shown(cx)
            && let Some(target) = self.target(cx)
        {
            let modifiers = self.pointer_modifiers;
            self.capture_screenshot(target, modifiers, cx);
        }
        cx.notify();
    }

    /// The colour under the pointer while the magnifier shows it.
    fn color_under_magnifier(&self, cx: &App) -> Option<String> {
        if !self.capture_settings.magnifier_enabled() {
            return None;
        }
        let select = self.select.read(cx);
        if let Some(point) = select
            .desktop_area
            .as_ref()
            .and_then(|area| area.drag_pointer)
        {
            let (display, pointer) = select
                .desktop_monitors
                .iter()
                .find_map(|monitor| Some((&monitor.display_id, monitor.local_pointer(point)?)))?;
            if display != &self.display_id {
                let (_, handle) = cx
                    .global::<app_windows::AppWindows>()
                    .overlays
                    .iter()
                    .find(|(id, _)| id == display)?;
                return handle.read(cx).ok()?.color_at(pointer, cx);
            }
            return self.color_at(pointer, cx);
        }
        self.color_at(self.pointer?, cx)
    }

    fn color_at(&self, pointer: (f32, f32), cx: &App) -> Option<String> {
        let image = self
            .frozen_frame(cx)
            .or_else(|| self.backdrop.image())
            .or_else(|| self.opening_still(cx))?;
        crate::capture_overlay::pixel_hex(&image, pointer, self.display_size)
    }

    /// Windows and Linux have no window list taken at open, so they use the
    /// live window under the pointer, which may extend onto another display.
    fn window_under(
        &self,
        point: (f32, f32),
        cx: &App,
    ) -> Option<crate::target_overlay::HoveredWindow> {
        if cfg!(target_os = "macos") {
            if crate::scrolling_capture::picker_armed()
                && self.window_stack_loaded
                && let Some(stack) = self.window_stack.as_deref()
            {
                return crate::capture_overlay::window_at(stack, point, self.capture_scale)
                    .cloned();
            }
            let stack = crate::capture_overlay::prefetched_window_stack(&self.display_id, cx)
                .unwrap_or_else(|| crate::capture_overlay::window_stack(&self.display_id));
            return crate::capture_overlay::window_at(&stack, point, self.capture_scale).cloned();
        }
        crate::devices::topmost_foreign_window_at_cursor()
            .as_ref()
            .and_then(HoveredWindow::from_window)
    }

    /// Whether the pointer itself drew a selection big enough to take: a
    /// snap can stretch a tiny drag past the minimum. Measured the way the
    /// selection is drawn, ⇧'s held axis and ⌥'s doubling included; a set
    /// ratio sizes the selection itself.
    fn pointer_drew_enough(&self, anchor: (f32, f32), position: Point<Pixels>, cx: &App) -> bool {
        if self.active_area_ratio(cx).is_some() {
            return true;
        }
        crate::capture_overlay::release_takes_capture(
            anchor,
            (f32::from(position.x), f32::from(position.y)),
            self.axis_lock,
            self.pointer_modifiers.alt,
            self.display_size,
        )
    }

    /// Follows ⇧ while a screenshot selection is being drawn: pressed, it
    /// holds the corner where it is; released, the corner follows the
    /// pointer again. True when the lock changed.
    fn shift_changed_while_drawing(&mut self, pointer: (f32, f32), cx: &App) -> bool {
        if !matches!(
            self.drag,
            Some(AreaDrag::Draw { .. } | AreaDrag::DesktopDraw { .. })
        ) || !self.screenshot_aids(cx)
        {
            return false;
        }
        let held = self.pointer_modifiers.shift;
        if held == self.axis_lock.is_some() {
            return false;
        }
        self.axis_lock = held.then(|| {
            if self.desktop_area_enabled(cx) {
                return pointer;
            }
            (
                pointer.0.clamp(0., self.display_size.0),
                pointer.1.clamp(0., self.display_size.1),
            )
        });
        true
    }

    fn screenshot_aids(&self, cx: &App) -> bool {
        let select = self.select.read(cx);
        !self.recording_area
            && select.recording_mode == Mode::Screenshot
            && select.mode == Some(TargetType::Area)
    }

    /// The screenshot picker, and Quick Capture in every mode: Cap's own
    /// crosshair, and a watch for a release that never arrives.
    fn picks_with_crosshair(&self, cx: &App) -> bool {
        self.screenshot_aids(cx) || self.all_in_one_shown(cx)
    }

    /// The crosshair while picking, unless the pointer is on a selection
    /// it can move or resize, where Cap's own cursors stay.
    fn show_picker_cursor(&self, cx: &App) {
        let on_selection = self.area_hover.is_some()
            || matches!(
                self.drag,
                Some(AreaDrag::Move { .. } | AreaDrag::Resize { .. })
            );
        if crate::scrolling_capture::picker_armed() {
            crate::capture_overlay::cursors::release();
        } else if self.picks_with_crosshair(cx) && !on_selection {
            if self
                .pointer
                .is_some_and(|pointer| self.over_all_in_one_hud(pointer, cx))
            {
                crate::capture_overlay::cursors::release();
            } else {
                crate::capture_overlay::cursors::set(
                    crate::capture_overlay::cursors::PickerCursor::Crosshair,
                );
            }
        }
    }

    /// Linux has no glass to lend the still grabbed as the picker opened, so
    /// the magnifier reads it here. Elsewhere the glass holds it.
    fn opening_still(&self, cx: &App) -> Option<Arc<gpui::RenderImage>> {
        (!crate::overlay_backdrop::SUPPORTED)
            .then(|| crate::capture_overlay::opening_backdrop(&self.display_id, cx))
            .flatten()
    }

    fn still_under_gnome_picker(&self, cx: &App) -> Option<Arc<gpui::RenderImage>> {
        if !crate::capture_overlay::stills_under_gnome_picker() {
            return None;
        }
        crate::capture_overlay::opening_backdrop(&self.display_id, cx)
    }

    fn frozen_frame(&self, cx: &App) -> Option<Arc<gpui::RenderImage>> {
        (self.select.read(cx).recording_mode == Mode::Screenshot)
            .then(|| crate::capture_overlay::frozen_frame(&self.display_id, cx))
            .flatten()
    }

    fn track_pointer(
        &mut self,
        position: Point<Pixels>,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let point = (f32::from(position.x), f32::from(position.y));
        let changed = self.pointer != Some(point) || self.pointer_modifiers != modifiers;
        self.pointer = Some(point);
        self.pointer_modifiers = modifiers;
        self.show_picker_cursor(cx);
        let follows_pointer = self.capture_settings.show_coordinates
            || self.capture_settings.crosshair != crate::capture_overlay::CrosshairMode::Disabled
            || self.capture_settings.magnifier_enabled();
        if changed && self.drag.is_none() && self.screenshot_aids(cx) {
            let redraw = if crate::scrolling_capture::picker_armed() {
                self.crop.is_none() && self.update_window_hover()
            } else {
                follows_pointer
            };
            if redraw {
                repaint(window, cx);
            }
        }
    }

    pub(crate) fn crosshair_shown(&self) -> bool {
        self.capture_settings
            .crosshair
            .shows(crate::capture_overlay::hold_key_held(&self.pointer_modifiers))
    }

    fn render_capture_aids(&self, window: &Window, cx: &App) -> Vec<gpui::AnyElement> {
        let pointer = match self
            .select
            .read(cx)
            .desktop_area
            .as_ref()
            .and_then(|area| area.drag_pointer)
        {
            Some(point) => self
                .monitor_rect()
                .and_then(|monitor| monitor.local_pointer(point)),
            None => self.pointer.filter(|_| self.is_active_display(window, cx)),
        };
        let Some(pointer) = pointer else {
            return Vec::new();
        };
        let settings = self.capture_settings;
        let display = self.display_size;
        let mut aids = Vec::new();
        if self.crosshair_shown() {
            aids.push(crate::capture_overlay::crosshair(pointer, display).into_any_element());
        }
        let drawn = match self.drag {
            Some(AreaDrag::Draw { .. }) => self.crop.map(|crop| (crop.width, crop.height)),
            _ => None,
        };
        let label = readout_pill(
            pointer,
            drawn,
            settings.show_coordinates,
            crate::text_capture::is_pending(),
        );
        // The pill sits by the selection's corner, which leaves the pointer
        // while ⇧ holds an axis.
        let corner = match (drawn, self.axis_lock) {
            (Some(_), Some(from)) => crate::capture_overlay::axis_locked(
                from,
                (
                    pointer.0.clamp(0., display.0),
                    pointer.1.clamp(0., display.1),
                ),
            ),
            _ => pointer,
        };
        let source = settings
            .magnifier_enabled()
            .then(|| {
                self.frozen_frame(cx)
                    .or_else(|| self.backdrop.image())
                    .or_else(|| self.opening_still(cx))
            })
            .flatten();
        let loupe = source.as_ref().and_then(|image| {
            crate::capture_overlay::loupe(pointer, display, image, label.clone())
        });
        match loupe {
            Some(loupe) => {
                aids.push(loupe.into_any_element());
                if let Some(hex) = source
                    .as_ref()
                    .and_then(|image| crate::capture_overlay::pixel_hex(image, pointer, display))
                {
                    let copied = self.color_copied.as_ref().is_some_and(|(copied, at)| {
                        *copied == hex && at.elapsed() < COLOR_COPIED_SHOWN
                    });
                    let text = if copied {
                        tr::capture_overlay::magnifier::hex_copied(&hex)
                    } else {
                        tr::capture_overlay::magnifier::hex_hint(&hex)
                    };
                    aids.push(
                        crate::capture_overlay::loupe_hex(pointer, display, text.to_string())
                            .into_any_element(),
                    );
                }
            }
            None => {
                if let Some(label) = label {
                    aids.push(
                        crate::capture_overlay::readout(corner, display, label)
                            .into_any_element(),
                    );
                }
            }
        }
        aids
    }

    fn capture_region(&self, target: &ScreenCaptureTarget, cx: &App) -> (f32, f32, f32, f32) {
        let whole = (0., 0., self.display_size.0, self.display_size.1);
        match target {
            ScreenCaptureTarget::Area { .. } => self
                .crop
                .map_or(whole, |crop| (crop.x, crop.y, crop.width, crop.height)),
            ScreenCaptureTarget::Window { .. } => self
                .select
                .read(cx)
                .active_window()
                .filter(|window| window.display_id == self.display_id)
                .and_then(|window| {
                    window
                        .bounds
                        .scaled(1. / self.capture_scale)
                        .intersected(self.display_size)
                })
                .map_or(whole, |bounds| {
                    (bounds.x, bounds.y, bounds.width, bounds.height)
                }),
            _ => whole,
        }
    }

    /// Every screenshot the picker takes: with the keys held as it was taken,
    /// from the frozen frame when the screen is frozen, after the self-timer
    /// when one is armed.
    fn capture_screenshot(
        &mut self,
        target: ScreenCaptureTarget,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let modifiers = crate::capture_overlay::keys_at_capture(modifiers);
        let mut options = crate::capture_overlay::CaptureOptions::from_modifiers(&modifiers);
        options.remember_area = matches!(target, ScreenCaptureTarget::Area { .. });
        if options.remember_area && self.screenshot_aids(cx) {
            crate::capture_overlay::key_hint_capture_taken();
        }
        let region = self.capture_region(&target, cx);
        if let Some(seconds) = crate::capture_overlay::armed_timer(cx) {
            options.cursor = Some(true);
            let display = self.display_id.clone();
            self.discard_area_drag(cx);
            self.snap_guides.clear();
            cx.defer(move |cx: &mut App| {
                crate::capture_overlay::start_countdown(
                    target, options, display, region, seconds, cx,
                )
            });
            cx.notify();
            return;
        }
        options.frozen = self.frozen_crop(&target, cx);
        cx.defer(move |cx: &mut App| crate::screenshot::take_screenshot_with(target, options, cx));
    }

    pub(super) fn frozen_crop(
        &self,
        target: &ScreenCaptureTarget,
        cx: &App,
    ) -> Option<crate::capture_overlay::FrozenCrop> {
        let frozen = self.frozen_frame(cx)?;
        #[cfg(windows)]
        if matches!(target, ScreenCaptureTarget::DesktopArea { .. }) {
            let plan = target.resolve_windows_desktop_area_plan()?;
            return crate::capture_overlay::frozen_desktop_area(&plan, |display| {
                crate::capture_overlay::frozen_frame(display, cx)
            });
        }
        let size = frozen.size(0);
        crate::capture_overlay::pixel_rect(
            self.capture_region(target, cx),
            self.display_size,
            (size.width.0 as u32, size.height.0 as u32),
        )
        .map(|rect| crate::capture_overlay::FrozenCrop {
            image: frozen,
            rect,
        })
    }
}

#[derive(Debug, PartialEq)]
enum ScreenshotDrawRelease {
    CaptureWindow(WindowId),
    SelectArea(AreaRect),
    StayArmed,
    Dismiss,
    KeepSelection,
}

struct ScreenshotDrawContext<'a> {
    scrolling: bool,
    is_click: bool,
    has_area_ratio: bool,
    picked: Option<&'a HoveredWindow>,
    display_id: &'a DisplayId,
    display_size: (f32, f32),
    capture_scale: f32,
    drew_enough: bool,
    crop: Option<AreaRect>,
}

fn scrolling_window_crop(
    picked: &HoveredWindow,
    display_id: &DisplayId,
    display_size: (f32, f32),
    capture_scale: f32,
) -> Option<AreaRect> {
    if &picked.display_id != display_id {
        return None;
    }
    let scale = if capture_scale > 0. {
        capture_scale
    } else {
        1.
    };
    let bounds = picked
        .bounds
        .scaled(1. / scale)
        .intersected(display_size)?;
    bounds
        .is_valid_for(crate::scrolling_capture::MIN_SIDE as f32)
        .then_some(bounds)
}

fn screenshot_draw_release(ctx: ScreenshotDrawContext<'_>) -> ScreenshotDrawRelease {
    if ctx.scrolling {
        if ctx.is_click {
            return match ctx.picked.and_then(|picked| {
                scrolling_window_crop(
                    picked,
                    ctx.display_id,
                    ctx.display_size,
                    ctx.capture_scale,
                )
            }) {
                Some(bounds) => ScreenshotDrawRelease::SelectArea(bounds),
                None => ScreenshotDrawRelease::StayArmed,
            };
        }
        let usable = ctx
            .crop
            .is_some_and(|crop| crop.is_valid_for(crate::scrolling_capture::MIN_SIDE as f32));
        return if usable {
            ScreenshotDrawRelease::KeepSelection
        } else {
            ScreenshotDrawRelease::StayArmed
        };
    }
    if !ctx.has_area_ratio
        && ctx.is_click
        && let Some(picked) = ctx.picked
    {
        return ScreenshotDrawRelease::CaptureWindow(picked.id.clone());
    }
    if !ctx.drew_enough
        || ctx.crop.is_none_or(|crop| {
            !crate::capture_overlay::big_enough_to_capture(crop.width, crop.height)
        })
    {
        return ScreenshotDrawRelease::Dismiss;
    }
    ScreenshotDrawRelease::KeepSelection
}

/// Ask for camera/mic access from the overlay. The macOS prompt floats above
/// the overlays, but System Settings is an ordinary window they would cover,
/// so a denied permission steps the picker aside before opening the pane.
fn request_media_access(permission: crate::permissions::OSPermission, cx: &mut App) {
    let access = crate::media_access::MediaAccess::global(cx);
    if access.read(cx).allowed(permission) {
        return;
    }
    let denied =
        access.read(cx).status(permission) == crate::permissions::OSPermissionStatus::Denied;
    if denied {
        cx.defer(move |cx| {
            app_windows::dismiss_target_overlays(cx);
            crate::media_access::MediaAccess::global(cx)
                .update(cx, |access, cx| access.request(permission, cx));
        });
    } else {
        access.update(cx, |access, cx| access.request(permission, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_probe_uses_only_a_current_matching_hover() {
        let hovered = HoveredWindow {
            id: "42".parse().unwrap(),
            app_name: "Browser".into(),
            display_id: "1".parse().unwrap(),
            bounds: rect(100., 20., 600., 300.),
        };
        let other = "43".parse().unwrap();
        let probe = probe_pinned_window(&hovered.id, Some(&hovered), |_| None);
        assert_eq!(
            probe.as_ref(),
            cfg!(target_os = "macos").then_some(&hovered)
        );

        let moved = HoveredWindow {
            id: other,
            bounds: rect(200., 30., 800., 600.),
            ..hovered.clone()
        };
        for hit in [Some(&hovered), None] {
            let probe = probe_pinned_window(&moved.id, hit, |id| {
                assert_eq!(id, &moved.id);
                Some(moved.clone())
            });
            assert_eq!(probe.as_ref(), Some(&moved));
            assert_eq!(probe_pinned_window(&moved.id, hit, |_| None), None);
        }
    }

    #[test]
    fn failed_window_icon_only_delays_the_same_id_until_retry() {
        let id: WindowId = "42".parse().unwrap();
        let other = "43".parse().unwrap();
        let now = Instant::now();
        let retry = (id.clone(), now + WINDOW_ICON_RETRY);
        assert!(icon_lookup_due(&id, None, now));
        assert!(!icon_lookup_due(&id, Some(&retry), now + POLL_INTERVAL));
        assert!(icon_lookup_due(&other, Some(&retry), now));
        assert!(icon_lookup_due(&id, Some(&retry), retry.1));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn focus_is_offered_on_x11() {
        assert!(FOCUS_SUPPORTED);
        assert!(crate::focus_border::SUPPORTED);
    }

    fn flatten(top: Hsla, under: gpui::Rgba) -> gpui::Rgba {
        let top = gpui::Rgba::from(top);
        gpui::Rgba {
            r: top.r * top.a + under.r * (1. - top.a),
            g: top.g * top.a + under.g * (1. - top.a),
            b: top.b * top.a + under.b * (1. - top.a),
            a: 1.,
        }
    }

    fn contrast(a: gpui::Rgba, b: gpui::Rgba) -> f32 {
        let (a, b) = (
            crate::theme::relative_luminance(a),
            crate::theme::relative_luminance(b),
        );
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn ink_contrast(ink: Hsla, under: gpui::Rgba) -> f32 {
        contrast(flatten(ink, under), under)
    }

    /// White is the worst case for light copy on the dimmed screen and
    /// black for dark copy; the rest are busy wallpapers in between.
    fn wallpapers() -> [gpui::Rgba; 5] {
        [
            rgb(0xffffff),
            rgb(0x000000),
            rgb(0xffd400),
            rgb(0x34c759),
            rgb(0x7f7f7f),
        ]
    }

    fn scrim(alpha: f32) -> Hsla {
        gpui::hsla(0., 0., 0., alpha)
    }

    #[test]
    fn display_details_distinguish_refresh_rate_from_capture_fps() {
        assert_eq!(
            display_details(3024, 1964, 119.88),
            "3024 × 1964  ·  120 Hz"
        );
        assert_eq!(display_details(1920, 1080, f64::NAN), "1920 × 1080");
        assert_eq!(display_details(1920, 1080, 0.), "1920 × 1080");
    }

    #[test]
    fn picker_and_start_labels_stay_legible_over_bright_and_dark_desktops() {
        for theme in [Theme::light(), Theme::dark()] {
            let fill = crate::capture_overlay::picker_fill(theme.is_dark());
            for wallpaper in wallpapers() {
                let surface = flatten(fill.into(), wallpaper);
                assert!(contrast(theme.gray_12, surface) >= 7.);
                assert!(contrast(theme.gray_11, surface) >= 4.5);
            }
            for accent in [theme.editor.accent_fill, theme.editor.accent_fill_2] {
                assert!(contrast(rgb(0xffffff), accent) >= 4.5);
                let hovered = flatten(crate::ui::start_pill::hover(), accent);
                assert!(contrast(rgb(0xffffff), hovered) >= 4.5);
            }
        }
    }

    #[test]
    fn overlay_copy_clears_wcag_aa_on_every_scrim() {
        let wash = Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), HIGHLIGHT_WASH);
        for wallpaper in wallpapers() {
            for (variant, scrim_alpha, washed) in [
                ("display", DISPLAY_SCRIM, false),
                ("display over", DISPLAY_SCRIM, true),
                ("window", WINDOW_SCRIM, true),
                ("camera only", CAMERA_SCRIM, false),
                ("area hint", AREA_HINT_SCRIM, false),
            ] {
                let mut under = flatten(scrim(scrim_alpha), wallpaper);
                if washed {
                    under = flatten(wash, under);
                }
                for (role, ink) in [("title", PLATE_TITLE_INK), ("body", PLATE_BODY_INK)] {
                    let ratio = ink_contrast(plate_ink(ink), under);
                    assert!(
                        ratio >= 4.5,
                        "{variant} {role} at {ratio:.2} over {wallpaper:?}"
                    );
                }
            }
        }
    }

    /// The window size chip: plate copy on the plate, resting and hovered.
    #[test]
    fn window_size_chip_clears_wcag_aa() {
        let wash = Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), HIGHLIGHT_WASH);
        for wallpaper in wallpapers() {
            let under = flatten(wash, flatten(scrim(WINDOW_SCRIM), wallpaper));
            for fill in [scrim(PLATE_FILL), plate_hover_fill()] {
                let chip = flatten(fill, under);
                let ratio = ink_contrast(plate_ink(PLATE_TITLE_INK), chip);
                assert!(ratio >= 4.5, "chip at {ratio:.2} over {wallpaper:?}");
                let chevron = ink_contrast(plate_ink(PLATE_BODY_INK), chip);
                assert!(chevron >= 3., "chevron at {chevron:.2} over {wallpaper:?}");
            }
        }
    }

    /// The black Camera only placeholder: light copy, and a glyph that
    /// clears the 3:1 graphics bar.
    #[test]
    fn empty_camera_placeholder_clears_wcag_aa() {
        let black = rgb(0x000000);
        assert!(ink_contrast(plate_ink(CAMERA_EMPTY_INK), black) >= 4.5);
        assert!(ink_contrast(plate_ink(0.65), black) >= 3.);
    }

    /// The Audio only stage in both themes: its title, helper line and
    /// caption clear 4.5:1, and the silent status dot clears 3:1.
    #[test]
    fn audio_stage_copy_clears_wcag_aa_in_both_themes() {
        for dark in [false, true] {
            let stage = StageInk::for_theme(dark);
            let lightness = if dark { 1. } else { 0. };
            for wallpaper in wallpapers() {
                let card = flatten(
                    audio_stage_fill(dark),
                    flatten(scrim(AUDIO_SCRIM), wallpaper),
                );
                for (role, alpha) in [
                    ("title", stage.title),
                    ("body", stage.body),
                    ("caption", stage.caption),
                ] {
                    let ratio = ink_contrast(gpui::hsla(0., 0., lightness, alpha), card);
                    assert!(
                        ratio >= 4.5,
                        "dark {dark} {role} at {ratio:.2} over {wallpaper:?}"
                    );
                }
                let dot = ink_contrast(gpui::hsla(0., 0., lightness, 0.45), card);
                assert!(dot >= 3., "dark {dark} dot at {dot:.2} over {wallpaper:?}");
            }
        }
    }

    /// OCR-006: Capture Text's drag shows "OCR" where the size would be;
    /// any other drag shows the size.
    #[test]
    fn text_capture_drag_reads_ocr() {
        let pointer = (10., 20.);
        let drawn = Some((120., 40.));
        assert_eq!(
            readout_pill(pointer, drawn, false, true).as_deref(),
            Some(tr::text_capture::overlay_pill())
        );
        assert_ne!(
            readout_pill(pointer, drawn, false, false).as_deref(),
            Some(tr::text_capture::overlay_pill())
        );
        assert_eq!(
            readout_pill(pointer, None, true, true),
            crate::capture_overlay::readout_label(pointer, None, true)
        );
    }

    #[test]
    fn tiny_screenshot_selections_draw_exactly_as_dragged() {
        // 5 x 5 is the smallest that is taken; it must stay 5 x 5.
        assert!(!screenshot_selection_snaps(5., 5.));
        assert!(!screenshot_selection_snaps(13., 400.));
        assert!(screenshot_selection_snaps(14., 14.));
        assert!(SCREENSHOT_SNAP_FROM >= 2. * crate::editor_canvas::SNAP_PX as f32);
    }

    #[test]
    fn picker_backdrops_respect_target_compositing() {
        assert!(!backdrop_suits(None));
        assert!(backdrop_suits(Some(TargetType::Area)));
        assert!(backdrop_suits(Some(TargetType::CameraOnly)));
        assert_eq!(
            backdrop_suits(Some(TargetType::Display)),
            !cfg!(any(windows, target_os = "macos"))
        );
        assert_eq!(
            backdrop_suits(Some(TargetType::Window)),
            !cfg!(any(windows, target_os = "macos"))
        );
    }

    fn ratio_of(area: AreaRect) -> f32 {
        area.width / area.height
    }

    fn inside(area: AreaRect, display: (f32, f32)) -> bool {
        area.x >= -0.01
            && area.y >= -0.01
            && area.right() <= display.0 + 0.01
            && area.bottom() <= display.1 + 0.01
    }

    /// A 0.6.1 report: the 0.6.0 picker could hold an area at 16:9, and the
    /// new one could not. Drawing with a ratio keeps it from any direction.
    #[test]
    fn a_drawn_area_keeps_the_chosen_aspect_ratio() {
        let display = (1920., 1080.);
        let ratio = ratio_value((16, 9));
        for pointer in [(900., 300.), (100., 900.), (1500., 1000.), (120., 140.)] {
            let area = area_from_anchor_with_ratio((800., 500.), pointer, ratio, display);
            assert!(
                (ratio_of(area) - ratio).abs() < 0.001,
                "{pointer:?}: {area:?}"
            );
            assert!(inside(area, display), "{pointer:?}: {area:?}");
        }
        // The longer span wins: a wide drag sets the width.
        let wide = area_from_anchor_with_ratio((100., 100.), (900., 300.), ratio, display);
        assert_eq!((wide.x, wide.y, wide.width), (100., 100., 800.));
        assert!((wide.height - 450.).abs() < 0.01);
        // A drag that would leave the display shrinks to fit instead.
        let edge = area_from_anchor_with_ratio((1800., 100.), (1900., 1000.), ratio, display);
        assert!(inside(edge, display) && (ratio_of(edge) - ratio).abs() < 0.001);
    }

    #[test]
    fn resizing_an_area_keeps_the_chosen_aspect_ratio() {
        let display = (1920., 1080.);
        let ratio = ratio_value((1, 1));
        let start = AreaRect {
            x: 400.,
            y: 300.,
            width: 400.,
            height: 400.,
        };
        for handle in AreaHandle::ALL {
            for pointer in [(1000., 900.), (100., 50.), (650., 520.)] {
                let area = if handle.east() != handle.west() && handle.north() != handle.south() {
                    let anchor = (
                        if handle.west() {
                            start.right()
                        } else {
                            start.x
                        },
                        if handle.north() {
                            start.bottom()
                        } else {
                            start.y
                        },
                    );
                    area_from_anchor_with_ratio(anchor, pointer, ratio, display)
                } else {
                    area_edge_resize_with_ratio(handle, start, pointer, ratio, display)
                };
                assert!(
                    area.height == 0. || (ratio_of(area) - ratio).abs() < 0.001,
                    "{handle:?} {pointer:?}: {area:?}"
                );
                assert!(inside(area, display), "{handle:?} {pointer:?}: {area:?}");
            }
        }
        // An east edge drag keeps the west edge and the centre line.
        let east =
            area_edge_resize_with_ratio(AreaHandle::East, start, (1000., 0.), ratio, display);
        assert_eq!((east.x, east.width), (400., 600.));
        assert_eq!(east.y + east.height / 2., 500.);
        // Past the opposite edge, the selection follows the pointer over it.
        let crossed =
            area_edge_resize_with_ratio(AreaHandle::East, start, (300., 0.), ratio, display);
        assert_eq!((crossed.x, crossed.width), (300., 100.));
        let crossed =
            area_edge_resize_with_ratio(AreaHandle::South, start, (0., 200.), ratio, display);
        assert_eq!((crossed.y, crossed.height), (200., 100.));
        let crossed =
            area_edge_resize_with_ratio(AreaHandle::West, start, (900., 0.), ratio, display);
        assert_eq!((crossed.x, crossed.width), (800., 100.));
    }

    #[test]
    fn quick_and_more_ratios_cover_every_ratio_once() {
        assert_eq!(area_menu_ratios(true), AREA_RATIOS);
        let mut all = QUICK_AREA_RATIOS.to_vec();
        all.extend(area_menu_ratios(false));
        all.sort();
        let mut expected = AREA_RATIOS.to_vec();
        expected.sort();
        assert_eq!(all, expected);
    }

    #[test]
    fn fill_takes_the_display_or_the_largest_centred_area_of_the_ratio() {
        let display = (1512., 982.);
        let free = area_fill(display, None);
        assert_eq!(
            (free.x, free.y, free.width, free.height),
            (0., 0., 1512., 982.)
        );
        let wide = area_fill(display, Some(16. / 9.));
        assert_eq!((wide.x, wide.width), (0., 1512.));
        assert!((wide.height - 850.5).abs() < 0.01);
        assert!((wide.y - (982. - wide.height) / 2.).abs() < 0.01);
        let tall = area_fill(display, Some(9. / 16.));
        assert_eq!((tall.y, tall.height), (0., 982.));
        assert!((tall.width - 552.375).abs() < 0.01);
        assert!((tall.x - (1512. - tall.width) / 2.).abs() < 0.01);
    }

    #[test]
    fn a_reshape_starts_and_ends_exactly_and_moves_monotonically() {
        let from = rect(10., 20., 300., 200.);
        let to = rect(100., 50., 640., 360.);
        assert_eq!(area_between(from, to, 0.), from);
        assert_eq!(area_between(from, to, 1.), to);
        assert_eq!(area_between(from, to, 3.), to);
        let mut previous = from.width;
        for step in 1..=20 {
            let width = area_between(from, to, step as f32 / 20.).width;
            assert!(width >= previous);
            previous = width;
        }
        assert!(area_between(from, to, 0.5).width > (from.width + to.width) / 2.);
    }

    #[test]
    fn choosing_a_ratio_reshapes_the_area_around_its_centre() {
        let display = (1920., 1080.);
        let area = area_with_ratio(
            AreaRect {
                x: 100.,
                y: 300.,
                width: 800.,
                height: 200.,
            },
            ratio_value((16, 9)),
            display,
        );
        assert_eq!((area.x, area.width), (100., 800.));
        assert!((area.height - 450.).abs() < 0.01);
        assert!((area.y + area.height / 2. - 400.).abs() < 0.01);
        assert!(inside(area, display));
    }

    #[test]
    fn a_single_overlay_remains_interactive_without_a_global_cursor_probe() {
        let display = "1".parse::<DisplayId>().unwrap();
        let other = "2".parse::<DisplayId>().unwrap();
        assert!(overlay_display_is_active(None, &display, true, false));
        assert!(!overlay_display_is_active(None, &display, false, false));
        assert!(overlay_display_is_active(
            Some(&display),
            &display,
            false,
            false
        ));
        assert!(!overlay_display_is_active(
            Some(&other),
            &display,
            true,
            false
        ));
    }

    #[test]
    fn native_window_hover_activates_the_correct_overlay_without_global_coordinates() {
        let display = "1".parse::<DisplayId>().unwrap();
        let other = "2".parse::<DisplayId>().unwrap();
        assert!(overlay_display_is_active(None, &display, false, true));
        assert!(!overlay_display_is_active(None, &display, false, false));
        assert!(!overlay_display_is_active(
            Some(&other),
            &display,
            false,
            true
        ));
    }

    #[test]
    fn area_controls_stay_above_the_dock_on_a_small_display() {
        let available = rect(0., 25., 1024., 684.);
        let height = CLUSTER_HEIGHT + 78. + SYSTEM_AUDIO_ROW_HEIGHT;
        let (x, y) = area_controls_position(rect(202., 216., 641., 361.), available, height);
        assert!(x >= available.x && x + CLUSTER_WIDTH <= available.right());
        assert!(y >= available.y && y + height <= available.bottom());
        assert!(y < 577.);
    }

    #[test]
    fn filled_selections_keep_the_primary_action_clear_of_the_toolbar() {
        for display in [(5120., 1440.), (1512., 982.), (800., 480.)] {
            let available = rect(0., 40., display.0, display.1 - 64.);
            for ratio in [None, Some(16. / 9.), Some(9. / 16.)] {
                let crop = area_fill(display, ratio);
                for height in [
                    CLUSTER_HEIGHT,
                    CLUSTER_HEIGHT + 78. + SYSTEM_AUDIO_ROW_HEIGHT,
                ] {
                    let (_, y) = area_controls_position(crop, available, height);
                    assert!(y >= AREA_TOOLBAR_BOTTOM + 12.);
                    assert!(y + height <= available.bottom());
                }
            }
        }
    }

    #[test]
    fn full_height_selections_leave_space_for_the_ratio_menu_and_key_hint() {
        for display in [(5120., 1440.), (1512., 982.), (1280., 720.), (1024., 600.)] {
            let available = rect(0., 24., display.0, display.1 - 48.);
            let crop = area_fill(display, Some(16. / 9.));
            for height in [
                CLUSTER_HEIGHT,
                CLUSTER_HEIGHT + 78. + SYSTEM_AUDIO_ROW_HEIGHT,
            ] {
                let (_, y) = area_controls_position(crop, available, height);
                assert!(y >= AREA_TOOLBAR_BOTTOM + 140.);
                assert!(y + height <= available.bottom() - 56.);
            }
        }
    }

    #[test]
    fn area_controls_respect_side_taskbars_and_bottom_edge_crops() {
        let available = rect(64., 24., 736., 416.);
        for crop in [rect(0., 0., 800., 480.), rect(600., 350., 180., 120.)] {
            let (x, y) = area_controls_position(
                crop,
                available,
                CLUSTER_HEIGHT + 78. + SYSTEM_AUDIO_ROW_HEIGHT,
            );
            assert!(x >= available.x && x + CLUSTER_WIDTH <= available.right());
            assert!(
                y >= available.y
                    && y + CLUSTER_HEIGHT + 78. + SYSTEM_AUDIO_ROW_HEIGHT <= available.bottom()
            );
        }
    }

    #[test]
    fn area_controls_keep_available_space_below_or_above_a_crop() {
        let available = rect(0., 0., 1280., 800.);
        assert_eq!(
            area_controls_position(rect(100., 100., 640., 360.), available, 166.).1,
            476.
        );
        assert_eq!(
            area_controls_position(rect(100., 500., 640., 240.), available, 166.).1,
            318.
        );
    }

    #[test]
    fn compositor_viewport_replaces_placeholder_size_and_clamps_the_selection() {
        let viewport = overlay_viewport_size((1024., 768.), (1920., 1080.));
        assert_eq!(viewport, (1024., 768.));
        let crop = rect(700., 400., 640., 480.).clamped(viewport);
        assert!(crop.x >= 0. && crop.y >= 0.);
        assert!(crop.right() <= 1024. && crop.bottom() <= 768.);
        assert_eq!(overlay_viewport_size((0., 0.), viewport), viewport);
        assert_eq!(overlay_viewport_size((f32::NAN, 768.), viewport), viewport);
        assert_eq!(
            overlay_viewport_size((1024., f32::INFINITY), viewport),
            viewport
        );
    }

    #[test]
    fn mode_menu_matches_menu_modes() {
        // `menuModes` order (`target-select-overlay.tsx:2064-2090`) with the
        // check on the current mode.
        let items = mode_menu_items(Mode::Instant);
        assert_eq!(
            items
                .iter()
                .map(|item| (item.label.to_string(), item.checked))
                .collect::<Vec<_>>(),
            vec![
                ("Studio mode".to_string(), false),
                ("Instant mode".to_string(), true),
                ("Screenshot mode".to_string(), false),
            ],
        );
        assert_eq!(MODE_MENU[2].1, Mode::Screenshot);
    }

    #[test]
    fn required_window_titles_match_exactly_or_fail_closed() {
        assert!(required_window_title_matches(None, None));
        assert!(required_window_title_matches(None, Some("Other window")));
        assert!(required_window_title_matches(
            Some("Synthetic target"),
            Some("Synthetic target")
        ));
        assert!(!required_window_title_matches(
            Some("Synthetic target"),
            Some("Synthetic target - private window")
        ));
        assert!(!required_window_title_matches(
            Some("Synthetic target"),
            Some("Private window")
        ));
        assert!(!required_window_title_matches(
            Some("Synthetic target"),
            None
        ));
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> AreaRect {
        AreaRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn area_rects_clamp_into_the_display() {
        let display = (1000., 800.);
        // Dragged off the right edge: pushed back, size preserved.
        assert_eq!(
            rect(950., 10., 200., 100.).clamped(display),
            rect(800., 10., 200., 100.)
        );
        // Bigger than the display: capped, not offset.
        assert_eq!(
            rect(-50., -50., 2000., 2000.).clamped(display),
            rect(0., 0., 1000., 800.)
        );
    }

    /// `MIN_SIZE` is 150x150 for a recording; anything smaller is drawn but
    /// not recordable. A screenshot only needs `MIN_SCREENSHOT_SIZE` (1px).
    #[test]
    fn area_validity_matches_the_min_size() {
        assert!(rect(0., 0., 150., 150.).is_valid_for(area_min_size(Mode::Studio)));
        assert!(!rect(0., 0., 149., 400.).is_valid_for(area_min_size(Mode::Studio)));
        assert!(!rect(0., 0., 400., 149.).is_valid_for(area_min_size(Mode::Studio)));
        assert!(rect(0., 0., 20., 20.).is_valid_for(area_min_size(Mode::Screenshot)));
        assert!(!rect(0., 0., 0.5, 20.).is_valid_for(area_min_size(Mode::Screenshot)));
    }

    /// The `ScreenCaptureTarget::Area` bounds are display-relative logical
    /// points -- the same space the overlay draws in, which is what makes the
    /// crop and the recording agree.
    #[test]
    fn area_bounds_are_display_relative_logical_points() {
        let bounds = rect(120., 64., 800., 600.).to_bounds();
        assert_eq!(bounds.position().x(), 120.);
        assert_eq!(bounds.position().y(), 64.);
        assert_eq!(bounds.size().width(), 800.);
        assert_eq!(bounds.size().height(), 600.);
    }

    #[test]
    fn scaled_overlay_selections_preserve_the_physical_capture_region() {
        let capture = rect(300., 240., 900., 600.);
        for (scale, expected) in [
            (1., rect(300., 240., 900., 600.)),
            (1.5, rect(200., 160., 600., 400.)),
            (2., rect(150., 120., 450., 300.)),
        ] {
            let overlay = capture.scaled(1. / scale);
            assert_eq!(overlay, expected);
            let bounds = overlay.scaled(scale).to_bounds();
            assert_eq!(bounds.position().x(), 300.);
            assert_eq!(bounds.position().y(), 240.);
            assert_eq!(bounds.size().width(), 900.);
            assert_eq!(bounds.size().height(), 600.);
        }
    }

    #[test]
    fn moving_area_snaps_to_display_centres_and_edges() {
        let display = (1000., 800.);
        let (centered, center_guides) = snap_area_rect(rect(446., 180., 100., 120.), display, &[]);
        assert_eq!(centered, rect(450., 180., 100., 120.));
        assert!(
            center_guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::V && guide.pos == 0.5)
        );

        let (edge, edge_guides) = snap_area_rect(rect(894., 180., 100., 120.), display, &[]);
        assert_eq!(edge, rect(900., 180., 100., 120.));
        assert!(
            edge_guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::V && guide.pos == 1.)
        );
    }

    #[test]
    fn drawing_endpoint_snaps_per_axis_within_seven_pixels() {
        let display = (1000., 800.);
        let (snapped, guides) = snap_area_point((496., 404.), display, &[]);
        assert_eq!(snapped, (500., 400.));
        assert!(
            guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::V && guide.pos == 0.5)
        );
        assert!(
            guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::H && guide.pos == 0.5)
        );

        let (unsnapped, guides) = snap_area_point((490., 390.), display, &[]);
        assert_eq!(unsnapped, (490., 390.));
        assert!(guides.is_empty());
    }

    #[test]
    fn only_an_overlay_drawing_the_meter_repaints_for_the_level() {
        assert!(!overlay_meter_moved(None, 0.8, 2.));
        assert!(overlay_meter_moved(Some(0.), 0.8, 2.));
        assert!(overlay_meter_moved(
            Some(0.5),
            0.5 + 1. / (CLUSTER_WIDTH * 2.),
            2.
        ));
        assert!(!overlay_meter_moved(
            Some(0.5),
            0.5 + 0.4 / (CLUSTER_WIDTH * 2.),
            2.
        ));
        assert!(!overlay_meter_moved(Some(0.), 0., 1.));
    }

    #[test]
    fn selection_hint_progress_repeats_like_a_gpui_animation() {
        let at = |ms| selection_hint_progress(Duration::from_millis(ms));
        assert_eq!(at(0), 0.);
        assert!((at(1400) - 0.5).abs() < 1e-4);
        assert!((at(2800 + 700) - 0.25).abs() < 1e-4);
        assert!((at(5 * 2800 + 1400) - 0.5).abs() < 1e-3);
        assert!(at(2799) < 1.);
    }

    #[test]
    fn selection_hint_paces_to_thirty_frames_a_second() {
        let frames = SELECTION_HINT_CYCLE.as_secs_f32() / SELECTION_HINT_FRAME.as_secs_f32();
        assert!((83.9..84.1).contains(&frames), "{frames}");
        // The click ring (`0.1..0.18` of the cycle) still gets several frames.
        let ring = 0.08 * SELECTION_HINT_CYCLE.as_secs_f32() / SELECTION_HINT_FRAME.as_secs_f32();
        assert!(ring >= 6., "{ring}");
    }

    #[test]
    fn selection_hint_curve_reaches_both_drag_extents() {
        assert_eq!(selection_drag_progress(0.), 0.);
        assert!((selection_drag_progress(0.5) - 1.).abs() < 0.001);
        assert_eq!(selection_drag_progress(1.), 0.);
    }

    #[test]
    fn an_area_snaps_to_windows_and_the_work_area() {
        let display = (1000., 800.);
        let window = AreaRect {
            x: 200.,
            y: 150.,
            width: 400.,
            height: 300.,
        };
        let work_area = AreaRect {
            x: 0.,
            y: 25.,
            width: 1000.,
            height: 700.,
        };
        let others = area_snap_rects(work_area, &[window], display);

        // A moving area's left edge 4 points off the window's lands on it.
        let (moved, guides) = snap_area_rect(
            AreaRect {
                x: 204.,
                y: 500.,
                width: 120.,
                height: 90.,
            },
            display,
            &others,
        );
        assert_eq!(moved.x, 200.);
        assert!(guides.iter().any(|guide| guide.axis == GuideAxis::V));

        // The dock's edge (the work area's bottom) catches a drawn corner.
        let ((_, y), _) = snap_area_point((700., 722.), display, &others);
        assert_eq!(y, 725.);
    }

    #[test]
    fn an_edge_handle_snaps_only_its_own_axis() {
        let display = (1000., 800.);
        let others = area_snap_rects(
            AreaRect {
                x: 0.,
                y: 0.,
                width: 1000.,
                height: 800.,
            },
            &[AreaRect {
                x: 300.,
                y: 300.,
                width: 200.,
                height: 200.,
            }],
            display,
        );
        // Near both the window's left edge and its top: an east/west handle
        // takes the x snap and leaves y alone.
        let ((x, y), guides) = snap_resize_point((303., 297.), display, &others, true, false);
        assert_eq!((x, y), (300., 297.));
        assert!(guides.iter().all(|guide| guide.axis == GuideAxis::V));
    }

    #[test]
    fn snap_rects_drop_tiny_whole_display_and_off_screen_windows() {
        let display = (1000., 800.);
        let whole = AreaRect {
            x: 0.,
            y: 0.,
            width: 1000.,
            height: 800.,
        };
        let windows = [
            // A badge.
            AreaRect {
                x: 10.,
                y: 10.,
                width: 20.,
                height: 20.,
            },
            // Fullscreen.
            whole,
            // On another display.
            AreaRect {
                x: 1200.,
                y: 0.,
                width: 400.,
                height: 400.,
            },
            // Half on this display: kept, cut to it.
            AreaRect {
                x: 800.,
                y: 100.,
                width: 400.,
                height: 300.,
            },
        ];
        let rects = area_snap_rects(whole, &windows, display);
        assert_eq!(rects.len(), 1);
        assert!((rects[0].x - 0.8).abs() < 1e-6);
        assert!((rects[0].w - 0.2).abs() < 1e-6);
    }
}

#[cfg(test)]
mod snap_to_ratio_tests {
    use super::*;
    use crate::editor_crop::COMMON_RATIOS;

    fn rect_from(anchor: (f32, f32), direction: (f32, f32), width: f32, height: f32) -> AreaRect {
        AreaRect {
            x: if direction.0 < 0. {
                anchor.0 - width
            } else {
                anchor.0
            },
            y: if direction.1 < 0. {
                anchor.1 - height
            } else {
                anchor.1
            },
            width,
            height,
        }
    }

    /// The fixed corner of `rect` when it was dragged from `anchor`.
    fn pinned_corner(rect: AreaRect, direction: (f32, f32)) -> (f32, f32) {
        (
            if direction.0 < 0. {
                rect.right()
            } else {
                rect.x
            },
            if direction.1 < 0. {
                rect.bottom()
            } else {
                rect.y
            },
        )
    }

    #[test]
    fn a_free_area_near_every_ratio_snaps_onto_it_from_every_corner() {
        let directions = [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)];
        // Logical sizes of a Retina laptop, a 1x 1440p display and a portrait one.
        for display in [(1512., 982.), (2560., 1440.), (1080., 1920.)] {
            let anchor = (display.0 / 2., display.1 / 2.);
            for (a, b) in COMMON_RATIOS {
                for ratio in [(a, b), (b, a)] {
                    let value = ratio_value(ratio);
                    let height = 200.;
                    for offset in [-0.008, 0.005] {
                        let width = height * (value + offset);
                        for direction in directions {
                            let rect = rect_from(anchor, direction, width, height);
                            let (snapped, landed) =
                                snap_area_to_ratio(rect, anchor, display, false, false, 1.)
                                    .unwrap_or_else(|| panic!("{ratio:?} {direction:?} {rect:?}"));
                            assert!((ratio_value(landed) - value).abs() < 1e-6, "{landed:?}");
                            assert_eq!(snapped.height, height);
                            assert!(
                                (snapped.width / snapped.height - value).abs()
                                    <= 0.5 / snapped.height,
                                "{ratio:?} {snapped:?}"
                            );
                            assert_eq!(pinned_corner(snapped, direction), anchor);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_ratio_snap_at_150_percent_lands_on_whole_pixels() {
        // A 600x400 px drag on a 150% display: 400 x 266.67 pt, already 3:2.
        let rect = AreaRect {
            x: 280.,
            y: 200.,
            width: 400.,
            height: 800. / 3.,
        };
        let (snapped, ratio) =
            snap_area_to_ratio(rect, (280., 200.), (1280., 720.), false, false, 1.5).unwrap();
        assert_eq!(ratio, (3, 2));
        assert_eq!((snapped.width * 1.5).round(), 600.);
        assert_eq!((snapped.height * 1.5).round(), 400.);
        assert!((snapped.height * 1.5 - 400.).abs() < 1e-3);
        // 1x and 2x keep rounding whole points.
        let (at_2x, _) =
            snap_area_to_ratio(rect, (280., 200.), (1280., 720.), false, false, 2.).unwrap();
        assert_eq!(at_2x.height, 267.);
    }

    #[test]
    fn a_free_area_far_from_any_ratio_stays_as_drawn() {
        let display = (1920., 1080.);
        let rect = AreaRect {
            x: 100.,
            y: 100.,
            width: 612.,
            height: 600.,
        };
        assert_eq!(
            snap_area_to_ratio(rect, (100., 100.), display, false, false, 1.),
            None
        );
    }

    #[test]
    fn a_very_small_area_never_snaps() {
        let display = (1920., 1080.);
        let tiny = AreaRect {
            x: 10.,
            y: 10.,
            width: 30.,
            height: 30.,
        };
        assert_eq!(
            snap_area_to_ratio(tiny, (10., 10.), display, false, false, 1.),
            None
        );
        let just_big_enough = AreaRect {
            width: 31.,
            height: 31.,
            ..tiny
        };
        assert_eq!(
            snap_area_to_ratio(just_big_enough, (10., 10.), display, false, false, 1.)
                .map(|(_, ratio)| ratio),
            Some((1, 1))
        );
    }

    #[test]
    fn an_edge_snap_on_one_axis_survives_the_ratio_snap() {
        let display = (1920., 1080.);
        let rect = AreaRect {
            x: 0.,
            y: 0.,
            width: 640.,
            height: 361.,
        };
        let (height_led, _) = snap_area_to_ratio(rect, (0., 0.), display, false, false, 1.).unwrap();
        assert_eq!((height_led.width, height_led.height), (642., 361.));
        let (width_held, _) = snap_area_to_ratio(rect, (0., 0.), display, true, false, 1.).unwrap();
        assert_eq!((width_held.width, width_held.height), (640., 360.));
        assert_eq!(
            snap_area_to_ratio(rect, (0., 0.), display, true, true, 1.),
            None
        );
    }

    #[test]
    fn a_ratio_snap_that_would_leave_the_display_is_skipped() {
        let display = (1920., 1080.);
        let rect = AreaRect {
            x: 1002.,
            y: 100.,
            width: 918.,
            height: 517.,
        };
        assert_eq!(
            snap_area_to_ratio(rect, (1002., 100.), display, false, false, 1.),
            None
        );
        let fits = AreaRect { x: 1000., ..rect };
        let (snapped, _) = snap_area_to_ratio(fits, (1000., 100.), display, false, false, 1.).unwrap();
        assert!(snapped.right() <= display.0);
    }

    fn legacy_060() -> serde_json::Value {
        serde_json::json!({
            "locked": true,
            "screenId": "2",
            "bounds": { "x": 120, "y": 80, "width": 1280, "height": 720 },
            "aspectRatio": [16, 9],
            "snapToRatio": false,
        })
    }

    #[test]
    fn a_060_users_area_preferences_come_across_once() {
        let mut section = serde_json::Map::new();
        assert!(merge_legacy_area_selection(
            &mut section,
            Some(&legacy_060())
        ));
        let mut expected = legacy_060();
        expected[LEGACY_IMPORTED] = true.into();
        assert_eq!(serde_json::Value::Object(section.clone()), expected);
        // Already imported: nothing changes, even if 0.6.0 writes again.
        let mut changed = legacy_060();
        changed["snapToRatio"] = true.into();
        assert!(!merge_legacy_area_selection(&mut section, Some(&changed)));
        assert_eq!(section["snapToRatio"], false);
    }

    #[test]
    fn what_063_saved_wins_over_060() {
        let mut section = serde_json::json!({
            "aspectRatio": [4, 3],
            "locked": false,
            "screenId": "1",
            "bounds": { "x": 0, "y": 0, "width": 400, "height": 300 },
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(merge_legacy_area_selection(
            &mut section,
            Some(&legacy_060())
        ));
        assert_eq!(section["aspectRatio"], serde_json::json!([4, 3]));
        assert_eq!(section["locked"], false);
        assert_eq!(section["screenId"], "1");
        assert_eq!(section["snapToRatio"], false);
    }

    #[test]
    fn no_060_preferences_means_snapping_stays_on() {
        let mut section = serde_json::Map::new();
        assert!(merge_legacy_area_selection(&mut section, None));
        assert_eq!(
            serde_json::Value::Object(section.clone()),
            serde_json::json!({ "legacyImported": true })
        );
        assert!(!merge_legacy_area_selection(
            &mut section,
            Some(&legacy_060())
        ));
        let mut section = serde_json::Map::new();
        let broken = serde_json::json!({ "locked": "yes", "snapToRatio": 0, "aspectRatio": null });
        assert!(merge_legacy_area_selection(&mut section, Some(&broken)));
        assert_eq!(
            serde_json::Value::Object(section),
            serde_json::json!({ "legacyImported": true })
        );
    }

    #[test]
    fn a_snap_toggle_before_the_import_does_not_suppress_it() {
        let mut section = serde_json::json!({ "snapToRatio": true })
            .as_object()
            .unwrap()
            .clone();
        assert!(merge_legacy_area_selection(
            &mut section,
            Some(&legacy_060())
        ));
        assert_eq!(section["snapToRatio"], true);
        assert_eq!(section["locked"], true);
        assert_eq!(section["aspectRatio"], serde_json::json!([16, 9]));
        assert_eq!(section[LEGACY_IMPORTED], true);
    }

    #[test]
    fn a_lock_follows_its_display_when_macos_renumbers_it() {
        let _store = TempStore::new("{}");
        let bounds = AreaRect {
            x: 560.,
            y: 315.,
            width: 800.,
            height: 450.,
        };
        let screen = |id: &str, uuid: Option<&str>| AreaScreen {
            id: id.into(),
            uuid: uuid.map(str::to_string),
        };
        let display = (1920., 1080.);
        store_locked_area(Some((&screen("34", Some("UUID-A")), bounds)));
        assert_eq!(
            locked_area_for(&screen("34", Some("UUID-A")), display, AREA_MIN_SIZE),
            Some(bounds)
        );
        assert_eq!(
            locked_area_for(&screen("46", Some("UUID-A")), display, AREA_MIN_SIZE),
            Some(bounds)
        );
        assert_eq!(
            locked_area_for(&screen("46", Some("UUID-B")), display, AREA_MIN_SIZE),
            None
        );
        assert_eq!(
            locked_area_for(&screen("46", None), display, AREA_MIN_SIZE),
            None
        );
        // Another display that inherited the old id is not the locked one.
        assert_eq!(
            locked_area_for(&screen("34", Some("UUID-B")), display, AREA_MIN_SIZE),
            None
        );
        // A lock saved without a UUID (0.6.0, or a display that has none)
        // still matches by id, and relocking drops a stale UUID.
        store_locked_area(Some((&screen("34", None), bounds)));
        assert_eq!(stored_locked_area().unwrap().screen_uuid, None);
        assert_eq!(
            locked_area_for(&screen("34", Some("UUID-A")), display, AREA_MIN_SIZE),
            Some(bounds)
        );
        assert_eq!(
            locked_area_for(&screen("46", Some("UUID-A")), display, AREA_MIN_SIZE),
            None
        );
    }

    #[test]
    fn webkit_storage_values_decode_from_utf16() {
        assert_eq!(
            decode_webkit_storage_hex("6C006900670068007400\n").as_deref(),
            Some("light")
        );
        assert_eq!(decode_webkit_storage_hex(""), None);
        assert_eq!(decode_webkit_storage_hex("6C0"), None);
        assert_eq!(decode_webkit_storage_hex("ZZ00"), None);
    }

    struct TempStore(std::path::PathBuf);

    impl TempStore {
        fn new(contents: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "cap-area-selection-{}.json",
                crate::store::new_uuid_v4()
            ));
            std::fs::write(&path, contents).unwrap();
            crate::store::set_test_tauri_store_path(Some(path.clone()));
            Self(path)
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            crate::store::set_test_tauri_store_path(None);
        }
    }

    #[test]
    fn an_imported_060_lock_reopens_on_its_display() {
        let store = TempStore::new(r#"{"general_settings":{"enableNotifications":true}}"#);
        assert!(stored_area_snap_to_ratio());
        crate::store::update_store_section(AREA_SELECTION_STORE, |section| {
            merge_legacy_area_selection(section, Some(&legacy_060()))
        });
        assert!(!stored_area_snap_to_ratio());
        assert_eq!(stored_area_ratio(), Some((16, 9)));
        let display = AreaScreen {
            id: "2".into(),
            uuid: None,
        };
        let other = AreaScreen {
            id: "1".into(),
            uuid: None,
        };
        let expected = AreaRect {
            x: 120.,
            y: 80.,
            width: 1280.,
            height: 720.,
        };
        assert_eq!(
            locked_area_for(&display, (1512., 982.), AREA_MIN_SIZE),
            Some(expected)
        );
        assert_eq!(locked_area_for(&other, (1512., 982.), AREA_MIN_SIZE), None);
        store_area_snap_to_ratio(true);
        assert!(stored_area_snap_to_ratio());
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&store.0).unwrap()).unwrap();
        assert_eq!(written["general_settings"]["enableNotifications"], true);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_060_webview_database_is_found_and_read() {
        let root = std::env::temp_dir().join(format!("cap-webkit-{}", crate::store::new_uuid_v4()));
        let dir = root.join("Default/salt/salt/LocalStorage");
        std::fs::create_dir_all(&dir).unwrap();
        let json = legacy_060().to_string();
        let hex = json
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let status = std::process::Command::new("/usr/bin/sqlite3")
            .arg(dir.join("localstorage.sqlite3"))
            .arg(format!(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL);\
                 INSERT INTO ItemTable VALUES ('cap-theme', X'6C006900670068007400');\
                 INSERT INTO ItemTable VALUES ('{LEGACY_AREA_SELECTION_KEY}', X'{hex}');"
            ))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(legacy_area_selection_in(&root), Ok(Some(legacy_060())));
        assert_eq!(legacy_area_selection_in(&root.join("missing")), Ok(None));

        // A file that is not a database is an unreadable one: the import
        // stays due rather than being recorded as done.
        let broken = root.join("broken/LocalStorage");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("localstorage.sqlite3"), b"not sqlite").unwrap();
        assert_eq!(legacy_area_selection_in(&root.join("broken")), Err(()));

        // A database without the key is simply no preferences.
        let other = root.join("other/LocalStorage");
        std::fs::create_dir_all(&other).unwrap();
        let status = std::process::Command::new("/usr/bin/sqlite3")
            .arg(other.join("localstorage.sqlite3"))
            .arg("CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL);")
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(legacy_area_selection_in(&root.join("other")), Ok(None));

        // A damaged value in the newest database falls through to an older
        // copy that still parses.
        let damaged = root.join("Default/newer/LocalStorage");
        std::fs::create_dir_all(&damaged).unwrap();
        let status = std::process::Command::new("/usr/bin/sqlite3")
            .arg(damaged.join("localstorage.sqlite3"))
            .arg(format!(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL);\
                 INSERT INTO ItemTable VALUES ('{LEGACY_AREA_SELECTION_KEY}', X'7B00');"
            ))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(legacy_area_selection_in(&root), Ok(Some(legacy_060())));
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn test_monitor(
        id: &str,
        phys_x: f32,
        phys_y: f32,
        phys_w: f32,
        phys_h: f32,
        scale: f32,
    ) -> DesktopMonitorRect {
        DesktopMonitorRect {
            display_id: id.parse().unwrap(),
            physical: AreaRect {
                x: phys_x,
                y: phys_y,
                width: phys_w,
                height: phys_h,
            },
            logical_size: (phys_w / scale, phys_h / scale),
        }
    }

    #[test]
    fn mixed_dpi_setcapture_drag_maps_exact_desktop_coordinates_and_slices() {
        let left_150 = test_monitor("1", -2560., -120., 2560., 1440., 1.5);
        let right_100 = test_monitor("2", 0., 180., 1920., 1080., 1.0);
        let monitors = vec![left_150.clone(), right_100.clone()];
        let union = desktop_union_bounds(&monitors).unwrap();

        let anchor_local = (1280., 120.);
        let release_local_under_setcapture = (3200. / 1.5, 920. / 1.5);
        let anchor_phys = local_to_desktop_physical(anchor_local, &left_150);
        let release_phys = local_to_desktop_physical(release_local_under_setcapture, &left_150);
        assert!((anchor_phys.0 - (-640.)).abs() < 0.01);
        assert!((anchor_phys.1 - 60.).abs() < 0.01);
        assert!((release_phys.0 - 640.).abs() < 0.01);
        assert!((release_phys.1 - 800.).abs() < 0.01);
        assert_eq!(left_150.local_pointer(release_phys), None);
        let (x, y) = right_100.local_pointer(release_phys).unwrap();
        assert!((x - 640.).abs() < 0.01);
        assert!((y - 620.).abs() < 0.01);

        let raw_rect = desktop_draw_rect(anchor_phys, release_phys, None, union);
        let classified = classify_desktop_selection(raw_rect, &monitors);
        let DesktopSelectionKind::MultiMonitor { bounds, screens } = classified else {
            panic!("expected multi-monitor selection, got {classified:?}");
        };
        assert_eq!(
            screens,
            vec![
                "1".parse::<DisplayId>().unwrap(),
                "2".parse::<DisplayId>().unwrap()
            ]
        );
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (-640., 60., 1280., 740.)
        );

        let slice_left = desktop_physical_to_local_slice(bounds, &left_150).unwrap();
        assert!(!slice_left.open_left);
        assert!(slice_left.open_right);
        assert!(!slice_left.open_top);
        assert!(!slice_left.open_bottom);
        assert!((slice_left.rect.x - 1280.).abs() < 0.05);
        assert!((slice_left.rect.y - 120.).abs() < 0.05);
        assert!((slice_left.rect.right() - left_150.logical_size.0).abs() < 0.05);

        let slice_right = desktop_physical_to_local_slice(bounds, &right_100).unwrap();
        assert!(slice_right.open_left);
        assert!(!slice_right.open_right);
        assert!(slice_right.open_top);
        assert!(!slice_right.open_bottom);
        assert!((slice_right.rect.x - 0.).abs() < 0.05);
        assert!((slice_right.rect.y - 0.).abs() < 0.05);
        assert!((slice_right.rect.width - 640.).abs() < 0.05);
        assert!((slice_right.rect.height - 620.).abs() < 0.05);

        assert_eq!(
            choose_controls_display(Some(release_phys), bounds, &screens, &monitors),
            "2".parse::<DisplayId>().unwrap()
        );
    }

    #[test]
    fn desktop_selection_collapses_back_to_single_monitor_and_supports_move_resize_ratio() {
        let left = test_monitor("1", 0., 0., 1920., 1080., 1.0);
        let right = test_monitor("2", 1920., 0., 1920., 1080., 1.25);
        let monitors = vec![left, right];
        let union = desktop_union_bounds(&monitors).unwrap();

        let single = classify_desktop_selection(
            AreaRect {
                x: 100.,
                y: 100.,
                width: 800.,
                height: 600.,
            },
            &monitors,
        );
        assert!(matches!(
            single,
            DesktopSelectionKind::SingleMonitor { ref display_id, .. }
                if *display_id == "1".parse::<DisplayId>().unwrap()
        ));

        let spanned = AreaRect {
            x: 1500.,
            y: 200.,
            width: 800.,
            height: 450.,
        };
        assert_eq!(
            desktop_area_zone_at((1505., 205.), spanned, 18.),
            Some(AreaZone::Handle(AreaHandle::NorthWest))
        );
        assert_eq!(
            desktop_area_zone_at((1900., 400.), spanned, 18.),
            Some(AreaZone::Inside)
        );

        let moved = desktop_move_rect(spanned, (100., 50.), union);
        assert_eq!(
            (moved.x, moved.y, moved.width, moved.height),
            (1600., 250., 800., 450.)
        );

        let resized = desktop_resize_rect(
            AreaHandle::East,
            spanned,
            (2500., 400.),
            Some(16. / 9.),
            union,
        );
        assert!((resized.width - 1000.).abs() < 0.5);
        assert!((resized.width / resized.height - 16. / 9.).abs() < 0.01);

        let reshaped = desktop_area_with_ratio(spanned, 1., union);
        assert!((reshaped.width - reshaped.height).abs() < 0.5);
    }

    #[test]
    fn scrolling_window_preview_and_click_agree_on_scaled_overlapping_windows() {
        let display = "1".parse::<DisplayId>().unwrap();
        let front = HoveredWindow {
            id: "42".parse::<WindowId>().unwrap(),
            app_name: "Front".into(),
            display_id: display.clone(),
            bounds: AreaRect {
                x: -80.,
                y: 100.,
                width: 880.,
                height: 800.,
            },
        };
        let mut back = front.clone();
        back.id = "43".parse::<WindowId>().unwrap();
        back.bounds.x = 0.;
        back.bounds.width = 1200.;
        let stack = [front, back];
        let at = |point| crate::capture_overlay::window_at(&stack, point, 2.);
        for (point, index) in [((399., 100.), 0), ((400., 100.), 1)] {
            let picked = at(point).unwrap();
            assert_eq!(picked.id, stack[index].id);
            let preview = scrolling_window_crop(picked, &display, (700., 400.), 2.).unwrap();
            assert_eq!(preview.x, 0.);
            assert_eq!(preview.width, [400., 600.][index]);
            assert_eq!(preview.height, 350.);
            assert_eq!(
                screenshot_draw_release(ScreenshotDrawContext {
                    scrolling: true,
                    is_click: true,
                    has_area_ratio: false,
                    picked: Some(picked),
                    display_id: &display,
                    display_size: (700., 400.),
                    capture_scale: 2.,
                    drew_enough: false,
                    crop: None,
                }),
                ScreenshotDrawRelease::SelectArea(preview)
            );
        }
        assert!(at((650., 100.)).is_none());
    }

    #[test]
    fn scrolling_bare_click_selects_window_area_or_stays_armed() {
        let display = "1".parse::<DisplayId>().unwrap();
        let other_display = "2".parse::<DisplayId>().unwrap();
        let window_id = "42".parse::<WindowId>().unwrap();
        let picked = HoveredWindow {
            id: window_id.clone(),
            app_name: "Browser".into(),
            display_id: display.clone(),
            bounds: AreaRect {
                x: -40.,
                y: 80.,
                width: 900.,
                height: 700.,
            },
        };
        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: true,
                has_area_ratio: false,
                picked: Some(&picked),
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::SelectArea(AreaRect {
                x: 0.,
                y: 80.,
                width: 860.,
                height: 700.,
            })
        );

        let scaled_picked = HoveredWindow {
            bounds: AreaRect {
                x: 200.,
                y: 100.,
                width: 800.,
                height: 600.,
            },
            ..picked.clone()
        };
        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: true,
                has_area_ratio: false,
                picked: Some(&scaled_picked),
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 2.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::SelectArea(AreaRect {
                x: 100.,
                y: 50.,
                width: 400.,
                height: 300.,
            })
        );

        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: true,
                has_area_ratio: false,
                picked: None,
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::StayArmed
        );

        let off_display = HoveredWindow {
            display_id: other_display,
            ..picked.clone()
        };
        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: true,
                has_area_ratio: false,
                picked: Some(&off_display),
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::StayArmed
        );

        let tiny_window = HoveredWindow {
            bounds: AreaRect {
                x: 20.,
                y: 20.,
                width: 10.,
                height: 10.,
            },
            ..picked.clone()
        };
        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: true,
                has_area_ratio: false,
                picked: Some(&tiny_window),
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::StayArmed
        );

        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: false,
                has_area_ratio: false,
                picked: None,
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: Some(AreaRect {
                    x: 10.,
                    y: 10.,
                    width: 8.,
                    height: 8.,
                }),
            }),
            ScreenshotDrawRelease::StayArmed
        );

        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: true,
                is_click: false,
                has_area_ratio: false,
                picked: None,
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: true,
                crop: Some(AreaRect {
                    x: 10.,
                    y: 10.,
                    width: 240.,
                    height: 180.,
                }),
            }),
            ScreenshotDrawRelease::KeepSelection
        );

        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: false,
                is_click: true,
                has_area_ratio: false,
                picked: Some(&picked),
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::CaptureWindow(window_id)
        );

        assert_eq!(
            screenshot_draw_release(ScreenshotDrawContext {
                scrolling: false,
                is_click: true,
                has_area_ratio: false,
                picked: None,
                display_id: &display,
                display_size: (1440., 900.),
                capture_scale: 1.,
                drew_enough: false,
                crop: None,
            }),
            ScreenshotDrawRelease::Dismiss
        );
    }
}
