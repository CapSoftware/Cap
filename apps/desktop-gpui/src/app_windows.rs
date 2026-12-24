//! Multi-window orchestration -- the `windows.rs` of the gpui app.
//!
//! The registry lives in a global; the recording flow is driven by observing
//! the [`RecordingSession`]: the caller opens the bar and hides the main
//! window *before* starting the engine (the bar's window number has to exist
//! to be excluded from capture, and the real app shows the bar in its
//! "Starting" state from t=0), and the observer closes the bar and reshows the
//! main window whenever the session comes back to rest.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    App, AppContext as _, Bounds, Entity, Global, Pixels, Size, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, point, px, size,
};
use scap_targets::DisplayId;

use crate::{
    camera_window::{self, CameraWindow},
    controls_window::ControlsWindow,
    editor_timeline,
    editor_window::{self, EditorWindow},
    i18n::tr,
    main_window::{MainWindow, Mode, TargetType},
    mode_select_window::{self, ModeSelectWindow},
    onboarding_window::{self, OnboardingWindow},
    platform,
    recording::{RecordingMode, StartConfig, StudioFinalization},
    screenshot_editor::{self, ScreenshotEditorWindow},
    session::{Phase, RecordingSession, StudioEditorPresentation},
    settings_window::{self, Page, SettingsWindow},
    target_overlay::{AreaRect, HoveredWindow, OverlayWindow, TargetSelect},
    teleprompter_window::{self, TeleprompterWindow},
};

/// Matches the Tauri `InProgressRecording` window and
/// `fake_window.rs` position math.
/// One button wider where the bar carries the draw button.
pub const CONTROLS_WIDTH: f32 = if crate::live_draw::SUPPORTED {
    384.
} else {
    352.
};
pub const CONTROLS_HEIGHT: f32 = 150.;
/// The bar alone, with its padding. A transparent window takes every click
/// inside its frame, so without an issue to show the window is only this
/// tall and the app under the empty space above the bar stays clickable.
pub const CONTROLS_BAR_HEIGHT: f32 = 64.;
const CONTROLS_FIT_TO_ISSUE: bool = cfg!(any(target_os = "macos", windows));
pub(crate) const CONTROLS_BOTTOM_OFFSET: f64 = 120.;
const TARGET_CONTROLS_OFFSET_Y: f64 = 48.;

#[cfg(any(target_os = "macos", test))]
mod editor_placement;
#[cfg(target_os = "linux")]
pub(crate) mod floating;

pub(crate) fn display_work_area(
    target: Option<&scap_targets::Display>,
    cx: &App,
) -> Option<Bounds<Pixels>> {
    #[cfg(target_os = "macos")]
    let display = target
        .and_then(|target| target.id().to_string().parse::<u64>().ok())
        .and_then(|id| cx.find_display(gpui::DisplayId::new(id)));
    #[cfg(not(target_os = "macos"))]
    let display = target.and_then(|target| platform_display_for_capture(target, cx));
    #[cfg(target_os = "linux")]
    if uses_wayland() {
        return target.and_then(capture_display_bounds);
    }
    // gpui's X11 display is the whole X screen, which spans every monitor:
    // with more than one, each takes its own monitor's bounds.
    #[cfg(target_os = "linux")]
    if let Some(area) = target.and_then(|target| x11_monitor_area(target, cx)) {
        return Some(area);
    }
    let display = display.or_else(|| cx.primary_display())?;
    let available = display.visible_bounds();
    #[cfg(target_os = "macos")]
    {
        let id = u64::from(display.id()).to_string().parse().ok()?;
        let bounds = scap_targets::Display::from_id(&id)
            .as_ref()
            .and_then(capture_display_bounds)?;
        Some(global_macos_work_area(available, bounds))
    }
    #[cfg(not(target_os = "macos"))]
    Some(available)
}

/// An area target's selection in the coordinates [`display_work_area`] uses,
/// for placing a window next to it.
pub(crate) fn area_selection_bounds(
    target: &ScreenCaptureTarget,
    cx: &App,
) -> Option<Bounds<Pixels>> {
    let ScreenCaptureTarget::Area { screen, bounds } = target else {
        return None;
    };
    let display = scap_targets::Display::from_id(screen)?;
    let origin = display_origin(&display, cx)?;
    Some(Bounds {
        origin: point(
            origin.x + px(bounds.position().x() as f32),
            origin.y + px(bounds.position().y() as f32),
        ),
        size: size(
            px(bounds.size().width() as f32),
            px(bounds.size().height() as f32),
        ),
    })
}

fn display_origin(display: &scap_targets::Display, cx: &App) -> Option<gpui::Point<Pixels>> {
    #[cfg(target_os = "linux")]
    if uses_wayland() {
        return capture_display_bounds(display).map(|bounds| bounds.origin);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        capture_display_bounds(display).map(|bounds| bounds.origin)
    }
    #[cfg(not(target_os = "macos"))]
    platform_display_for_capture(display, cx).map(|display| display.bounds().origin)
}

#[cfg(target_os = "linux")]
pub(crate) fn uses_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        && (std::env::var_os("DISPLAY").is_none()
            || std::env::var("XDG_SESSION_TYPE")
                .is_ok_and(|session| session.eq_ignore_ascii_case("wayland")))
}

#[cfg(not(target_os = "macos"))]
fn platform_display_for_capture(
    target: &scap_targets::Display,
    cx: &App,
) -> Option<std::rc::Rc<dyn gpui::PlatformDisplay>> {
    #[cfg(target_os = "linux")]
    if let Some(uuid) = target.raw_handle().wayland_uuid()
        && let Some(display) = cx
            .displays()
            .into_iter()
            .find(|display| display.uuid().is_ok_and(|candidate| candidate == uuid))
    {
        return Some(display);
    }
    #[cfg(target_os = "windows")]
    if let Ok(id) = target.id().to_string().parse::<u64>()
        && let Some(display) = cx.find_display(gpui::DisplayId::new(id))
    {
        return Some(display);
    }
    let displays = cx.displays();
    // A named output that matched nothing is not matched by position either.
    #[cfg(target_os = "linux")]
    let named = target.raw_handle().wayland_uuid().is_some();
    #[cfg(not(target_os = "linux"))]
    let named = false;
    let bounds = capture_display_bounds(target).filter(|_| !named);
    let mut matching = displays
        .iter()
        .filter(|display| bounds.is_some_and(|bounds| display.bounds().contains(&bounds.center())));
    let found = matching.next().cloned();
    #[cfg(target_os = "linux")]
    let found = found.filter(|_| !(uses_wayland() && matching.next().is_some()));
    #[cfg(target_os = "linux")]
    if found.is_none() && uses_wayland() {
        // One output on each side cannot be the wrong one, whatever its name
        // or position (a compositor may report neither the same way to both).
        if displays.len() == 1 && scap_targets::Display::list().len() == 1 {
            return displays.into_iter().next();
        }
        tracing::warn!(
            uuid = ?target.raw_handle().wayland_uuid(),
            ?bounds,
            candidates = ?displays
                .iter()
                .map(|display| {
                    (
                        display
                            .uuid()
                            .map(|uuid| uuid.to_string())
                            .unwrap_or_else(|error| error.to_string()),
                        display.bounds(),
                    )
                })
                .collect::<Vec<_>>(),
            "no Wayland output matches the capture display"
        );
    }
    found
}

pub(crate) fn gpui_display_id(
    target: Option<&scap_targets::Display>,
    cx: &App,
) -> Option<gpui::DisplayId> {
    #[cfg(target_os = "windows")]
    {
        target
            .and_then(|target| platform_display_for_capture(target, cx))
            .map(|display| display.id())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (target, cx);
        None
    }
}

/// `display`'s bounds in gpui's points on an X11 screen with more than one
/// monitor; `None` with one, where the screen is the monitor.
#[cfg(target_os = "linux")]
pub(crate) fn x11_monitor_area(display: &scap_targets::Display, cx: &App) -> Option<Bounds<Pixels>> {
    if scap_targets::Display::list().len() < 2 {
        return None;
    }
    let (root_width, _) = crate::x11_query::root_size()?;
    let screen = cx.primary_display()?.bounds();
    x11_points(capture_display_bounds(display)?, root_width, screen.size.width)
}

/// `area` (gpui's points) less the window manager's panels and docks on an
/// X11 screen with one monitor, as `_NET_WORKAREA` has them; `area` as it is
/// elsewhere, or when the window manager says nothing usable about it.
/// `_NET_WORKAREA` is one rectangle for the whole X screen, so with more than
/// one monitor a panel on one would also cut into the others.
#[cfg(target_os = "linux")]
pub(crate) fn x11_panel_free(area: Bounds<Pixels>, cx: &App) -> Bounds<Pixels> {
    if uses_wayland() || scap_targets::Display::list().len() > 1 {
        return area;
    }
    let work = crate::x11_query::work_area()
        .zip(crate::x11_query::root_size())
        .and_then(|((x, y, width, height), (root_width, _))| {
            let pixels = Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(width as f32), px(height as f32)),
            };
            x11_points(
                pixels,
                root_width,
                cx.primary_display()?.bounds().size.width,
            )
        });
    work.map_or(area, |work| clear_of_panels(area, work))
}

/// The part of `area` inside the screen's `work` area; a cut that leaves
/// less than half of `area` either way is not taken.
#[cfg(target_os = "linux")]
fn clear_of_panels(area: Bounds<Pixels>, work: Bounds<Pixels>) -> Bounds<Pixels> {
    let clear = area.intersect(&work);
    if clear.size.width * 2. < area.size.width || clear.size.height * 2. < area.size.height {
        area
    } else {
        clear
    }
}

/// The X11 monitor holding `point` (gpui's global points), where the X screen
/// has more than one.
#[cfg(target_os = "linux")]
pub(crate) fn x11_monitor_at(point: (f32, f32), cx: &App) -> Option<(f32, f32, f32, f32)> {
    scap_targets::Display::list()
        .iter()
        .filter_map(|display| x11_monitor_area(display, cx))
        .map(|area| {
            (
                f32::from(area.origin.x),
                f32::from(area.origin.y),
                f32::from(area.size.width),
                f32::from(area.size.height),
            )
        })
        .find(|(x, y, width, height)| {
            point.0 >= *x && point.0 < x + width && point.1 >= *y && point.1 < y + height
        })
}

/// Monitor `bounds` in X11 pixels as gpui points, given the root's width in
/// pixels and in points.
#[cfg(target_os = "linux")]
fn x11_points(bounds: Bounds<Pixels>, root_pixels: u32, root_points: Pixels) -> Option<Bounds<Pixels>> {
    let points = f32::from(root_points);
    if root_pixels == 0 || points <= 0. {
        return None;
    }
    let scale = points / root_pixels as f32;
    Some(Bounds {
        origin: point(bounds.origin.x * scale, bounds.origin.y * scale),
        size: size(bounds.size.width * scale, bounds.size.height * scale),
    })
}

fn capture_display_bounds(display: &scap_targets::Display) -> Option<Bounds<Pixels>> {
    let bounds = display.raw_handle().logical_bounds()?;
    Some(Bounds {
        origin: point(
            px(bounds.position().x() as f32),
            px(bounds.position().y() as f32),
        ),
        size: size(
            px(bounds.size().width() as f32),
            px(bounds.size().height() as f32),
        ),
    })
}

#[cfg(target_os = "macos")]
fn global_macos_work_area(
    mut available: Bounds<Pixels>,
    display: Bounds<Pixels>,
) -> Bounds<Pixels> {
    // GPUI's macOS work area is relative to its own display's top-left corner
    // (`visible_bounds` in gpui_macos). Windows opened without a display ID need
    // primary-display coordinates, so a display above or below the primary one
    // has to carry its global origin across.
    available.origin += display.origin;
    available
}

fn inset_work_area(available: Bounds<Pixels>) -> Bounds<Pixels> {
    let inset = point(
        px(16.).min((available.size.width - px(1.)).max(px(0.)) / 2.),
        px(16.).min((available.size.height - px(1.)).max(px(0.)) / 2.),
    );
    Bounds {
        origin: available.origin + inset,
        size: size(
            (available.size.width - inset.x * 2.).max(px(1.)),
            (available.size.height - inset.y * 2.).max(px(1.)),
        ),
    }
}

fn fit_window_bounds(bounds: Bounds<Pixels>, available: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = size(
        bounds.size.width.min(available.size.width).max(px(1.)),
        bounds.size.height.min(available.size.height).max(px(1.)),
    );
    Bounds {
        origin: point(
            bounds.origin.x.clamp(
                available.origin.x,
                available.origin.x + (available.size.width - size.width).max(px(0.)),
            ),
            bounds.origin.y.clamp(
                available.origin.y,
                available.origin.y + (available.size.height - size.height).max(px(0.)),
            ),
        ),
        size,
    }
}

fn opening_window_placement(
    preferred: Size<Pixels>,
    cx: &App,
) -> (Bounds<Pixels>, Option<gpui::DisplayId>) {
    let target = scap_targets::Display::get_containing_cursor();
    let display_id = gpui_display_id(target.as_ref(), cx);
    let bounds = match display_work_area(target.as_ref(), cx) {
        Some(available) => {
            let available = inset_work_area(available);
            fit_window_bounds(
                Bounds::centered_at(available.center(), preferred),
                available,
            )
        }
        None => Bounds::centered(display_id, preferred, cx),
    };
    (bounds, display_id)
}

#[cfg(target_os = "linux")]
fn wayland_editor_area(mut display: Bounds<Pixels>) -> Bounds<Pixels> {
    // The portal gives the entire output, including the shell panel and
    // the compositor's title bar. GPUI sizes only the client surface.
    let reserved = px(80.).min(display.size.height / 6.);
    display.origin.y += reserved / 2.;
    display.size.height -= reserved;
    display
}

#[cfg(target_os = "linux")]
fn wayland_editor_fallback(
    displays: impl Iterator<Item = Bounds<Pixels>>,
) -> Option<Bounds<Pixels>> {
    // The compositor can choose any output when the pointer is unavailable.
    displays.reduce(|mut fit, next| {
        fit.size.width = fit.size.width.min(next.size.width);
        fit.size.height = fit.size.height.min(next.size.height);
        fit
    })
}

pub(crate) fn fitted_editor_placement(
    preferred: Size<Pixels>,
    top_share: f32,
    cx: &App,
) -> (Bounds<Pixels>, Option<gpui::DisplayId>) {
    let target = scap_targets::Display::get_containing_cursor();
    let display_id = gpui_display_id(target.as_ref(), cx);
    let area = display_work_area(target.as_ref(), cx);
    #[cfg(target_os = "linux")]
    let area = if uses_wayland() {
        area.or_else(|| {
            wayland_editor_fallback(
                cx.displays()
                    .into_iter()
                    .map(|display| display.visible_bounds()),
            )
        })
        .map(wayland_editor_area)
    } else {
        area
    };
    let bounds = match area {
        Some(available) => {
            let free = (available.size.height - preferred.height).max(px(0.));
            // Whole points: AppKit rounds each edge of a fractional frame on
            // its own, which can add a point to the height.
            let origin = point(
                px(
                    f32::from(available.origin.x + (available.size.width - preferred.width) / 2.)
                        .round(),
                ),
                px(f32::from(available.origin.y + free * top_share).round()),
            );
            fit_window_bounds(
                Bounds {
                    origin,
                    size: preferred,
                },
                inset_work_area(available),
            )
        }
        None => Bounds::centered(display_id, preferred, cx),
    };
    (bounds, display_id)
}

const SCREENSHOT_EDITOR_TOP_SHARE: f32 = 0.44;

fn fitted_window_min_size(preferred: Size<Pixels>, bounds: Bounds<Pixels>) -> Size<Pixels> {
    size(
        preferred.width.min(bounds.size.width),
        preferred.height.min(bounds.size.height),
    )
}

pub struct AppWindows {
    pub main: WindowHandle<MainWindow>,
    pub controls: Option<WindowHandle<ControlsWindow>>,
    pub camera: Option<WindowHandle<CameraWindow>>,
    pub settings: Option<WindowHandle<SettingsWindow>>,
    pub onboarding: Option<WindowHandle<OnboardingWindow>>,
    pub mode_select: Option<WindowHandle<ModeSelectWindow>>,
    pub teleprompter: Option<WindowHandle<TeleprompterWindow>>,
    /// One target-select overlay per display, keyed by display so a mode
    /// switch can keep the ones it still wants.
    pub overlays: Vec<(DisplayId, WindowHandle<OverlayWindow>)>,
    /// One editor per `.cap` path, reused on re-open -- the gpui spelling of
    /// `EditorWindowIds { ids: Arc<Mutex<Vec<(PathBuf, u32)>>> }`
    /// (`windows.rs:3656-3659`). The Tauri app keys its label off an
    /// incrementing id; the path is the identity in both.
    pub editors: Vec<(PathBuf, WindowHandle<EditorWindow>)>,
    deleting_editors: HashSet<PathBuf>,
    preparing_cleanup: crate::editor_preparing::PreparingCleanupRegistry,
    /// One screenshot editor per `.cap` bundle -- the gpui spelling of
    /// `ScreenshotEditorWindowIds`, keyed by the bundle directory.
    pub screenshot_editors: Vec<(PathBuf, WindowHandle<ScreenshotEditorWindow>)>,
    /// `hasHiddenMainWindowForPicker` (`new-main/index.tsx:2016-2059`): the
    /// main window hides while the target picker is up, and comes back only on
    /// a dismissal that reveals ("cancelled" -- Escape, the overlay's close
    /// button, the tile toggled off). A recording start hands the foreground
    /// to the bar instead. Set even when the window was already hidden (the
    /// tray path): the Tauri effect does the same, which is why cancelling a
    /// tray-opened picker reveals the main window, unless
    /// `keepMainHiddenOnCancel` is set.
    pub main_hidden_for_picker: bool,
    /// Whether the main window was on screen when the picker hid it. The
    /// copy/save screenshot finish and a cancel under `keepMainHiddenOnCancel`
    /// reveal the main window only when it was.
    pub main_visible_before_picker: bool,
    /// [`hide_main_window`] put the main window away and
    /// [`show_main_window_after_capture_pause`] has not brought it back since.
    /// State the app owns, unlike a visibility probe that also reads a
    /// minimized window or a hidden app as gone.
    pub main_hidden_by_app: bool,
    /// The user closed the main window ([`request_close_main`]) and nothing
    /// has shown it since. Closing Settings or the last editor leaves it
    /// closed rather than bringing back a window the user put away; the tray,
    /// the dock and the shortcuts still reach it.
    main_closed_by_user: bool,
    /// Whether the main window was on screen when Settings took its place.
    /// Closing Settings over a video editor brings it back only when it was.
    main_showing_before_settings: bool,
    /// `hiddenForPicker` in the editor's record modal
    /// (`ClipsSidebar.tsx:311-341, 413-426`): the editor window that hid
    /// itself for an editor-owned target picker ("Record a new clip"). A
    /// cancelled dismissal reveals *that* editor -- never the main window --
    /// and clears the session's editor recording target; a recording start
    /// clears the flag without revealing, because the editor stays hidden
    /// until the finish path hands it the foreground.
    pub editor_hidden_for_picker: Option<PathBuf>,
    /// Where the camera bubble sat before a window picker parked it inside the
    /// highlighted window -- see [`CameraPark`].
    pub camera_park: CameraPark,
    /// The recording bar's "Show camera preview" turned the bubble off. It
    /// is hidden, not closed, so a Studio capture keeps excluding the same
    /// window when it comes back.
    camera_preview_hidden: bool,
    #[cfg(target_os = "linux")]
    clean_capture: Option<CleanCaptureUi>,
    #[cfg(target_os = "linux")]
    clean_capture_generation: u64,
    /// When the person closed the main window during a Wayland countdown:
    /// the stopped start then leaves it closed.
    #[cfg(target_os = "linux")]
    main_closed_during_count: Option<std::time::Instant>,
    /// A display or area recording that keeps the controls on screen where
    /// they are not in the video, instead of hiding Cap.
    #[cfg(target_os = "linux")]
    visible_capture: Option<VisibleCapture>,
    /// The last start's controls turned out to be on the shared display: the
    /// next start hides Cap instead.
    #[cfg(target_os = "linux")]
    hide_next_capture: bool,
    #[cfg(target_os = "linux")]
    deferred_editors: std::collections::HashMap<PathBuf, Option<String>>,
}

#[cfg(target_os = "linux")]
struct CleanCaptureUi {
    floating: Option<floating::Setup>,
    generation: u64,
    config: Option<StartConfig>,
    gate: CleanCaptureGate,
    camera: Option<WindowHandle<CameraWindow>>,
    camera_was_visible: bool,
    main_was_visible: bool,
    requested_inputs: CleanCaptureInputs,
    preview_was_rendering: Option<bool>,
    wayland: bool,
    retained_windows: Vec<(gpui::AnyWindowHandle, bool)>,
    restoring: bool,
    restoration_error: Option<String>,
    /// A start that had no Stop control to hide behind: it runs with Cap's
    /// controls visible once the windows this lease hid are back.
    visible_fallback: Option<StartConfig>,
    keep_main_away: bool,
    /// Seconds left on the countdown shown in the main window before Cap
    /// hides. The recording cannot start while it runs.
    countdown: Option<u32>,
    /// Set when that countdown reached zero, so the recording that follows
    /// does not count down again behind the hidden windows.
    countdown_shown: bool,
    /// Wait for the share or the first protected X11 frame before counting down.
    count_after_grant: Option<u32>,
    /// Restore the main window when a share or its countdown is cancelled.
    counting_after_grant: bool,
}

#[cfg(target_os = "linux")]
impl CleanCaptureUi {
    fn begin_restore(&mut self) -> bool {
        self.config = None;
        if self.restoring {
            return false;
        }
        self.restoring = true;
        true
    }

    fn prepare_restore_retry(&mut self, phase: Phase, instant_cleanup_safe: bool) -> bool {
        if phase != Phase::Idle
            || !instant_cleanup_safe
            || !self.wayland
            || self.restoration_error.is_none()
        {
            return false;
        }
        self.config = None;
        self.restoration_error = None;
        self.restoring = false;
        self.keep_main_away = false;
        true
    }

    fn take_start_config(&mut self, generation: u64) -> Option<StartConfig> {
        if self.generation != generation
            || !self.gate.started
            || self.countdown.is_some()
            || self.restoring
            || self.restoration_error.is_some()
        {
            return None;
        }
        self.config.take()
    }

    fn cancel_main_visibility(&self, keep_main: bool) -> Option<bool> {
        (!keep_main || !self.gate.started || self.counting()).then_some(keep_main)
    }

    fn remember_camera(
        &mut self,
        camera: Option<WindowHandle<CameraWindow>>,
        visible: bool,
        rendering: bool,
    ) {
        // The second hide at the end of the countdown sees an already hidden preview.
        if self.preview_was_rendering.is_none() {
            self.camera = camera;
            self.camera_was_visible = visible;
            self.preview_was_rendering = Some(rendering);
        }
    }

    fn counting(&self) -> bool {
        self.countdown.is_some() || self.counting_after_grant
    }

    /// What the restore leaves the main window as: shown after a cancelled
    /// countdown, hidden after the person closed it.
    fn restore_main_as(&mut self, shown: bool, is_main: impl Fn(gpui::AnyWindowHandle) -> bool) {
        self.main_was_visible = shown;
        for (handle, visible) in &mut self.retained_windows {
            if is_main(*handle) {
                *visible = shown;
            }
        }
    }

    /// One second of the visible countdown. `None` when this countdown no
    /// longer owns the lease (cancelled, restoring or replaced).
    fn countdown_tick(&mut self, generation: u64) -> Option<u32> {
        if self.generation != generation
            || !self.gate.started
            || self.restoring
            || self.config.is_none()
        {
            return None;
        }
        let remaining = self.countdown?.saturating_sub(1);
        if remaining == 0 {
            self.countdown = None;
            self.countdown_shown = true;
        } else {
            self.countdown = Some(remaining);
        }
        Some(remaining)
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum CleanCaptureReopenAction {
    Continue,
    RetryRestore,
    WaitForRestore,
}

#[cfg(target_os = "linux")]
fn clean_capture_reopen_action(
    lease: Option<&mut CleanCaptureUi>,
    phase: Phase,
    instant_cleanup_safe: bool,
) -> CleanCaptureReopenAction {
    let Some(lease) = lease else {
        return CleanCaptureReopenAction::Continue;
    };
    if lease.prepare_restore_retry(phase, instant_cleanup_safe) {
        CleanCaptureReopenAction::RetryRestore
    } else if lease.wayland && lease.restoring {
        CleanCaptureReopenAction::WaitForRestore
    } else {
        CleanCaptureReopenAction::Continue
    }
}

#[cfg(target_os = "linux")]
#[derive(PartialEq)]
struct CleanCaptureInputs {
    camera: Option<crate::recording::DeviceOrModelID>,
    microphone: Option<String>,
}

#[cfg(target_os = "linux")]
impl CleanCaptureInputs {
    fn current(cx: &App) -> Self {
        let feeds = crate::feeds::Feeds::global(cx);
        let feeds = feeds.read(cx);
        Self {
            camera: feeds.camera.as_ref().map(|camera| camera.id.clone()),
            microphone: feeds.microphone.clone(),
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct CleanCaptureGate {
    pressed: bool,
    started: bool,
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum CleanCaptureAction {
    Start,
    Stop,
}

#[cfg(target_os = "linux")]
impl CleanCaptureGate {
    fn shortcut(&mut self, state: global_hotkey::HotKeyState) -> Option<CleanCaptureAction> {
        if state == global_hotkey::HotKeyState::Pressed {
            self.pressed = true;
            return None;
        }
        if !std::mem::take(&mut self.pressed) {
            return None;
        }
        if self.started {
            Some(CleanCaptureAction::Stop)
        } else {
            self.started = true;
            Some(CleanCaptureAction::Start)
        }
    }
}

#[derive(Default)]
pub struct CameraPark {
    original: Option<CameraSnapshot>,
    mode: Option<TargetType>,
    last_window: Option<scap_targets::WindowId>,
    last_area: Option<AreaRect>,
    area_target: Option<(DisplayId, AreaRect)>,
    released: bool,
    epoch: u64,
    generation: u64,
    pending: Option<CameraPlacement>,
}

#[derive(Clone, Copy)]
struct CameraSnapshot {
    handle: WindowHandle<CameraWindow>,
    bounds: AreaRect,
    picker_size: Option<(f32, f32)>,
}

#[derive(Clone, Copy)]
enum CameraSizeOverride {
    Preserve,
    Set(Option<(f32, f32)>),
}

#[derive(Clone, Copy)]
struct CameraPlacement {
    camera: WindowHandle<CameraWindow>,
    bounds: AreaRect,
    size_override: CameraSizeOverride,
}

impl CameraPark {
    fn invalidate_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
    }

    fn reset_selection(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.original = None;
        self.mode = None;
        self.last_window = None;
        self.last_area = None;
        self.area_target = None;
        self.released = false;
    }
}

impl Global for AppWindows {}

pub(crate) fn remove_popup_window_chrome(native: Option<platform::NativeWindow>, cx: &mut App) {
    let Some(native) = native else {
        return;
    };

    cx.spawn(async move |_| platform::remove_popup_window_chrome(&native))
        .detach();
}

pub(crate) fn export_in_flight(cx: &App) -> bool {
    if !cx.has_global::<AppWindows>() {
        return false;
    }

    let windows = cx.global::<AppWindows>();
    windows.editors.iter().any(|(_, handle)| {
        handle
            .read(cx)
            .ok()
            .and_then(|editor| editor.export.as_ref())
            .is_some_and(|export| export.phase.is_busy())
    }) || windows.screenshot_editors.iter().any(|(_, handle)| {
        handle
            .read(cx)
            .is_ok_and(ScreenshotEditorWindow::export_in_flight)
    })
}

pub(crate) fn flush_pending_editor_saves(cx: &mut App) -> Result<(), String> {
    if !cx.has_global::<AppWindows>() {
        return Ok(());
    }

    let windows = cx.global::<AppWindows>();
    let editors: Vec<_> = windows.editors.iter().map(|(_, handle)| *handle).collect();
    let screenshot_editors: Vec<_> = windows
        .screenshot_editors
        .iter()
        .map(|(_, handle)| *handle)
        .collect();

    for handle in editors {
        if let Ok(result) = handle.update(cx, |editor, _, cx| editor.flush_pending_saves(cx)) {
            result?;
        }
    }

    for handle in screenshot_editors {
        if let Ok(pending) = handle.update(cx, |editor, _, _| editor.pending_save()) {
            let mut pending = pending.borrow_mut();
            pending.flush();
            if pending.pending_inverse()
                && !matches!(
                    pending.project_state(),
                    crate::screenshot_editor::ProjectState::Replaced
                )
            {
                return Err(crate::i18n::tr::screenshot_canvas::save::failed().to_string());
            }
        }
    }
    Ok(())
}

pub(crate) fn register_windows(main: WindowHandle<MainWindow>, cx: &mut App) {
    cx.set_global(AppWindows {
        main,
        controls: None,
        camera: None,
        settings: None,
        onboarding: None,
        mode_select: None,
        teleprompter: None,
        overlays: Vec::new(),
        editors: Vec::new(),
        deleting_editors: HashSet::new(),
        preparing_cleanup: crate::editor_preparing::PreparingCleanupRegistry::default(),
        screenshot_editors: Vec::new(),
        main_hidden_for_picker: false,
        main_visible_before_picker: false,
        main_hidden_by_app: false,
        main_closed_by_user: false,
        main_showing_before_settings: false,
        editor_hidden_for_picker: None,
        camera_park: CameraPark::default(),
        camera_preview_hidden: false,
        #[cfg(target_os = "linux")]
        clean_capture: None,
        #[cfg(target_os = "linux")]
        clean_capture_generation: 0,
        #[cfg(target_os = "linux")]
        main_closed_during_count: None,
        #[cfg(target_os = "linux")]
        visible_capture: None,
        #[cfg(target_os = "linux")]
        hide_next_capture: false,
        #[cfg(target_os = "linux")]
        deferred_editors: std::collections::HashMap::new(),
    });
}

/// Install the registry and wire the session observer that tears the bar down
/// when a recording ends (stop, delete, or a failed start).
pub fn init(main: WindowHandle<MainWindow>, session: Entity<RecordingSession>, cx: &mut App) {
    register_windows(main, cx);

    // The global-Escape drain: the Carbon hotkey (registered only while the
    // target picker is up -- `open_target_overlays`) posts here, and the
    // dismissal runs with a clean borrow. One task for the life of the
    // process, the tray-channel shape.
    let escape = platform::escape_hotkey_events();
    cx.spawn(async move |cx| {
        while escape.recv_async().await.is_ok() {
            cx.update(|cx| {
                if crate::live_draw::escape(cx) || crate::scrolling_capture::escape(cx) {
                    return;
                }
                if crate::all_in_one::escape(cx) {
                    return;
                }
                if TargetSelect::global(cx).read(cx).mode.is_some() && !cancel_area_drags(cx) {
                    dismiss_target_overlays(cx);
                }
            });
        }
    })
    .detach();

    let thumbnails = crate::recording::studio_thumbnail_events();
    cx.spawn(async move |cx| {
        while thumbnails.recv_async().await.is_ok() {
            cx.update(|cx| {
                crate::tray::refresh_previous(cx);
                crate::recordings_overlay::thumbnails_written(cx);
                refresh_library_after_delete(cx);
                crate::menus::recheck_pending_quit(cx);
            });
        }
    })
    .detach();

    let mut last_phase = Phase::Idle;
    cx.observe(&session, move |session, cx| {
        let phase = session.read(cx).phase;
        let recording = matches!(phase, Phase::Recording { .. });
        if recording != matches!(last_phase, Phase::Recording { .. }) {
            // `RecordingStarted` / `RecordingStopped` in `create_tray`: the
            // status item becomes a stop button while a capture runs.
            crate::tray::set_recording(recording, cx);
        }
        let paused = matches!(phase, Phase::Recording { paused: true });
        if paused != matches!(last_phase, Phase::Recording { paused: true }) {
            crate::tray::set_paused(paused, cx);
        }
        let scopes = crate::hotkeys::RecordingScopes {
            markers: session.read(cx).markers_available(),
            drawing: crate::live_draw::availability(session.read(cx), cx).is_ok(),
        };
        crate::hotkeys::set_recording_scopes(scopes, cx);
        if !recording {
            crate::live_draw::end(cx);
        }
        if phase == Phase::Stopping {
            open_preparing_studio_editor(&session, cx);
        }
        if phase != Phase::Idle && last_phase == Phase::Idle {
            crate::recordings_overlay::hide_for(crate::recordings_overlay::Capture::Recording, cx);
            // Screenshot UI stays up but out of the recording where windows
            // can be excluded; elsewhere the cards step aside as before.
            if SCREENSHOT_UI_EXCLUDABLE {
                crate::screenshot_card::set_capture_excluded(true, cx);
                set_screenshot_ui_capture_hidden(screenshot_ui_windows(cx), true, cx);
            } else {
                crate::screenshot_card::hide_for(crate::screenshot_card::Capture::Recording, cx);
            }
        }
        if phase == Phase::Idle && last_phase != Phase::Idle {
            #[cfg(target_os = "linux")]
            if !session.read(cx).instant_cleanup_safe() {
                return;
            }
            close_controls(&session, cx);
            close_target_overlays(cx);
            #[cfg(target_os = "linux")]
            keep_main_away_after_recording(&session, cx);
            // The clean-capture lease keeps the bubble closed until it is
            // released, so the hidden preview reopens only after it.
            #[cfg(target_os = "linux")]
            if !restore_clean_capture_ui(cx) {
                return;
            }
            if cx.global::<AppWindows>().camera_preview_hidden {
                set_camera_preview_shown(true, cx);
            }
            let (finished_studio, studio_behaviour, preparing_editor, finished_instant, deleted) =
                session.update(cx, |session, _| {
                    (
                        session.finished_studio.take(),
                        session.studio_behaviour.take(),
                        session.take_preparing_studio_editor(),
                        std::mem::take(&mut session.finished_instant),
                        std::mem::take(&mut session.deleted_recording),
                    )
                });
            // The in-editor re-record target is consumed first, before
            // `postStudioRecordingBehaviour` is even consulted -- the order
            // `apply_post_studio_editor_behaviour` checks them
            // (`src-tauri/src/recording.rs:3268-3287`). `take` on every path,
            // clean or not: the fallback at `recording.rs:3225-3237` does the
            // same so a cancelled or failed recording still restores the
            // editor and cannot leak its target into the next session.
            let main = cx.global::<AppWindows>().main;
            main.update(cx, |view, _, _| {
                view.cancel_deep_link_start();
            })
            .ok();
            let editor_target =
                session.update(cx, |session, _| session.take_editor_recording_target());
            if let Some(editor_path) = editor_target {
                editor_recording_finished(editor_path, finished_studio, cx);
            } else if let Some(preparing) =
                preparing_editor.filter(|pending| pending.presentation.suppresses_completion_open())
            {
                let key = editor_key(&preparing.project_path);
                if !cx
                    .global::<AppWindows>()
                    .editors
                    .iter()
                    .any(|(path, _)| path == &key)
                {
                    restore_after_editor_close(&key, cx);
                } else {
                    park_idle_camera_preview(cx);
                }
            } else {
                // `postStudioRecordingBehaviour` (`openEditor` is the
                // default): a cleanly-stopped studio recording goes straight
                // to the editor, main window staying hidden --
                // `editor_closed` brings it back once the last editor goes
                // away. `doNothing` leaves it in the library with Cap out of
                // the way, and `showOverlay` puts the recording in the
                // floating overlay with Cap kept out of the way the same.
                // Every other path (instant, failures) reshows the main window
                // as before.
                // A clean instant recording reshows it only for "Show Cap";
                // otherwise the browser tab, or the copied link alone, is
                // the completion and Cap stays out of the way. A recording
                // deleted from the bar reshows it only for "Reopen recording
                // window", as the Tauri `delete_recording` did.
                let settings = crate::store::GeneralSettings::load();
                let behaviour =
                    studio_behaviour.unwrap_or(settings.post_studio_recording_behaviour);
                // A main window reopened mid-recording (even if minimized
                // since) takes the reshow too, which resumes its inputs.
                let main_away = |cx: &mut App| {
                    cx.global::<AppWindows>().main_hidden_by_app
                        && !main
                            .update(cx, |_, window, _| main_window_on_screen(window))
                            .unwrap_or(true)
                };
                let keep_hidden_after_instant = finished_instant
                    && settings.post_instant_behaviour()
                        != crate::store::PostInstantBehaviour::ShowCap
                    && instant_away_chosen(&settings)
                    && main_away(cx);
                let keep_hidden_after_delete = deleted
                    && settings.post_deletion_behaviour
                        == crate::store::PostDeletionBehaviour::DoNothing
                    && deletion_away_chosen()
                    && main_away(cx);
                match (finished_studio, behaviour) {
                    (Some(project_dir), crate::store::PostStudioBehaviour::OpenEditor) => {
                        open_editor(project_dir, cx)
                    }
                    (Some(_), crate::store::PostStudioBehaviour::DoNothing) => {
                        park_idle_camera_preview(cx);
                        crate::menus::schedule_dock_sync(cx);
                    }
                    (Some(project_dir), crate::store::PostStudioBehaviour::ShowOverlay) => {
                        crate::recordings_overlay::show_studio_recording(project_dir, cx);
                        park_idle_camera_preview(cx);
                        crate::menus::schedule_dock_sync(cx);
                    }
                    (None, _) if keep_hidden_after_instant => {
                        tracing::info!("main window kept hidden after the Instant recording");
                        park_idle_camera_preview(cx);
                        crate::menus::schedule_dock_sync(cx);
                    }
                    (None, _) if keep_hidden_after_delete => {
                        tracing::info!("main window kept hidden after the deleted recording");
                        park_idle_camera_preview(cx);
                        crate::menus::schedule_dock_sync(cx);
                    }
                    (None, _) if take_main_closed_during_count(cx) => {
                        tracing::info!("main window kept closed after the countdown it closed");
                        park_idle_camera_preview(cx);
                        crate::menus::schedule_dock_sync(cx);
                    }
                    _ => show_main_window(cx),
                }
            }
            // `NewStudioRecordingAdded` -> `add_new_item_to_cache` +
            // `refresh_tray_menu`. The reshow is where the main window's own
            // Recents is rescanned, so the tray's Previous rides the same seam.
            crate::tray::refresh_previous(cx);
            // `apply_content_protection(app, false)` in `clear_recording_state`
            // (`lib.rs:896-912`) when the recording ends: an always-excluded
            // window is invisible on capture-based displays, so the protection
            // only holds while a capture is running. This is the one seam every
            // ending passes through -- a clean stop, the bar's delete, and a
            // start that failed all land on `Phase::Idle`. (A *restart* does
            // not: it goes `Recording -> Starting -> Idle -> Starting` inside a
            // single entity update, so the observer never sees `Idle` and the
            // protection carries into the new recording -- which is the Tauri
            // net effect too, where `restart_recording` clears it and the
            // immediately-following `start_recording` puts it straight back.)
            restore_content_protection(cx);
            if SCREENSHOT_UI_EXCLUDABLE {
                crate::screenshot_card::set_capture_excluded(false, cx);
                set_screenshot_ui_capture_hidden(screenshot_ui_windows(cx), false, cx);
            }
            crate::recordings_overlay::show_after(
                crate::recordings_overlay::Capture::Recording,
                cx,
            );
            crate::screenshot_card::show_after(crate::screenshot_card::Capture::Recording, cx);
        }
        last_phase = phase;
    })
    .detach();

    // The `cap-desktop://action` executor (see `crate::deeplink`): started
    // here because the actions dispatch into this registry, which now exists.
    // The Tauri app orders it the same way -- `DeepLinkActionExecutor::new` in
    // `setup`, before `on_open_url` is wired (`lib.rs:5449`).
    crate::deeplink::init(cx);
}

fn open_preparing_studio_editor(session: &Entity<RecordingSession>, cx: &mut App) {
    let Some(pending) = session.read(cx).preparing_studio_editor().cloned() else {
        return;
    };
    if !pending.capture_stopped
        || pending.presentation != StudioEditorPresentation::Pending
        || !pending.finalization.is_finalizing()
        || session.read(cx).studio_behaviour != Some(crate::store::PostStudioBehaviour::OpenEditor)
    {
        return;
    }
    #[cfg(target_os = "linux")]
    if !restore_clean_capture_ui(cx) {
        return;
    }
    session.update(cx, |session, _| {
        if let Some(current) = session.preparing_studio_editor_mut() {
            current.presentation = StudioEditorPresentation::Attempted;
        }
    });
    open_editor(pending.project_path, cx);
    if session
        .read(cx)
        .preparing_studio_editor()
        .is_some_and(|pending| matches!(pending.presentation, StudioEditorPresentation::Opened(_)))
    {
        close_controls(session, cx);
        close_target_overlays(cx);
        close_camera_window(cx);
        restore_content_protection(cx);
    }
}

/// `createThemeListener` + `commands.setTheme`: persist is already done; this
/// forces native appearance on every open window and invalidates so each
/// `sync_appearance` rebuilds the palette.
pub fn broadcast_theme(cx: &mut App) {
    if !cx.has_global::<AppWindows>() {
        return;
    }
    let windows = cx.global::<AppWindows>();
    let main = windows.main;
    let settings = windows.settings;
    let onboarding = windows.onboarding;
    let mode_select = windows.mode_select;
    let teleprompter = windows.teleprompter;
    let controls = windows.controls;
    let camera = windows.camera;
    let overlays: Vec<_> = windows.overlays.iter().map(|(_, handle)| *handle).collect();
    let editors: Vec<_> = windows.editors.iter().map(|(_, handle)| *handle).collect();
    let screenshot_editors: Vec<_> = windows
        .screenshot_editors
        .iter()
        .map(|(_, handle)| *handle)
        .collect();

    let refresh = |window: &mut gpui::Window, cx: &mut gpui::App| {
        crate::theme::apply_native(window, cx);
    };

    let _ = main.update(cx, |_, window, cx| {
        refresh(window, cx);
        cx.notify();
    });
    if let Some(handle) = settings {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    if let Some(handle) = onboarding {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    if let Some(handle) = mode_select {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    if let Some(handle) = teleprompter {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    if let Some(handle) = controls {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    if let Some(handle) = camera {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    for handle in overlays {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    for handle in editors {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    for handle in screenshot_editors {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            cx.notify();
        });
    }
    let meeting_windows = crate::meetings_ui::MeetingWindows::dock_windows(cx)
        .into_iter()
        .chain(crate::meetings_ui::MeetingWindows::panel_windows(cx));
    for handle in meeting_windows.collect::<Vec<_>>() {
        let _ = handle.update(cx, |_, window, cx| {
            refresh(window, cx);
            window.refresh();
        });
    }
}

/// `makeKeyAndOrderFront:` re-enters gpui's window callbacks, so it runs from
/// a task, never inside the borrow that decided to call it (the
/// `place_overlay_panel` rule).
///
/// Public because the tray's "Open Main Window" is exactly this
/// (`ShowCapWindow::Main { init_target_mode: None }`).
pub fn show_main_window(cx: &mut App) {
    // During a visible Wayland recording the main window could open on the
    // recorded display: the recording pauses first, and main opens on the
    // next ask.
    #[cfg(target_os = "linux")]
    if pause_visible_capture_for_window(cx) {
        if visible_capture_cleanup_wait(cx) {
            schedule_window_after_capture(show_main_window, cx);
        }
        return;
    }
    #[cfg(target_os = "linux")]
    crate::tray::login_window_shown();
    #[cfg(target_os = "linux")]
    {
        // Showing Cap ends any close that would keep it hidden.
        cx.global_mut::<AppWindows>().main_closed_during_count = None;
        let session = RecordingSession::global(cx);
        let phase = session.read(cx).phase;
        let instant_cleanup_safe = session.read(cx).instant_cleanup_safe();
        match clean_capture_reopen_action(
            cx.global_mut::<AppWindows>().clean_capture.as_mut(),
            phase,
            instant_cleanup_safe,
        ) {
            CleanCaptureReopenAction::RetryRestore => {
                begin_retained_capture_restore(cx);
                return;
            }
            CleanCaptureReopenAction::WaitForRestore => return,
            CleanCaptureReopenAction::Continue => {}
        }
    }
    #[cfg(target_os = "linux")]
    if clean_capture_active(cx) && RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        RecordingSession::global(cx).update(cx, |session, cx| {
            session.show_clean_capture_controls(cx);
        });
        return;
    }
    show_main_window_after_capture_pause(cx);
}

pub(crate) fn show_main_window_after_capture_pause(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && !RecordingSession::global(cx).read(cx).instant_cleanup_safe()
    {
        RecordingSession::global(cx).update(cx, |session, cx| session.stop(cx));
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let session = RecordingSession::global(cx);
        let phase = session.read(cx).phase;
        let instant_cleanup_safe = session.read(cx).instant_cleanup_safe();
        match clean_capture_reopen_action(
            cx.global_mut::<AppWindows>().clean_capture.as_mut(),
            phase,
            instant_cleanup_safe,
        ) {
            CleanCaptureReopenAction::RetryRestore => {
                begin_retained_capture_restore(cx);
                return;
            }
            CleanCaptureReopenAction::WaitForRestore => return,
            CleanCaptureReopenAction::Continue => {}
        }
    }
    #[cfg(target_os = "linux")]
    if clean_capture_active(cx) {
        let session = RecordingSession::global(cx);
        if !session.read(cx).clean_capture_controls_safe() {
            session.update(cx, |session, cx| session.show_clean_capture_controls(cx));
            return;
        }
    }
    tracing::info!("showing the main window");
    if crate::store::should_show_onboarding() {
        open_onboarding(cx);
        return;
    }
    let windows = cx.global_mut::<AppWindows>();
    windows.main_hidden_by_app = false;
    windows.main_closed_by_user = false;
    let resume_inputs = RecordingSession::global(cx).read(cx).phase == Phase::Idle;
    if resume_inputs {
        crate::feeds::Feeds::global(cx).update(cx, |feeds, cx| feeds.resume_camera_preview(cx));
    }
    let reset_target = RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && cx.global::<AppWindows>().editor_hidden_for_picker.is_none();
    if reset_target {
        let picker_open = {
            let windows = cx.global::<AppWindows>();
            windows.main_hidden_for_picker || !windows.overlays.is_empty()
        };
        if let Some(handle) = committed_area_overlay(cx)
            && preparing_recording(cx)
        {
            platform::unregister_escape_hotkey();
            make_recording_area_passive(handle, cx);
        } else if picker_open {
            restore_arranged_windows(cx);
            close_target_overlays(cx);
        }
        cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
    }
    let main = cx.global::<AppWindows>().main;
    let native = main
        .update(cx, |view, window, cx| {
            if resume_inputs {
                view.resume_device_restore(cx);
            }
            if reset_target {
                view.show_recorder(cx);
                view.clear_target(cx);
            }
            #[cfg(target_os = "linux")]
            if window.retained_visibility().is_some() {
                match window.set_retained_visibility(true) {
                    Ok(receipt) => observe_visibility(receipt, true, cx),
                    Err(error) => tracing::warn!(%error, "could not restore the main window"),
                }
            } else if let Err(error) = platform::set_x11_window_visible(window, true) {
                tracing::warn!(%error, "could not show the X11 main window");
            }
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            // The recording flow leaves foreign titlebar buttons on the
            // hidden window (see `restore_borderless_style`); strip them
            // before the window is visible again.
            platform::restore_borderless_style(native);
            platform::show_native(native);
            tracing::info!("main window shown");
        }
        // The unit-3 macOS 26 display-link repair, and the reason a window
        // hidden before its FIRST paint reshows as nothing at all: AppKit
        // reports it visible (alpha 1, on the active Space) but it has no
        // backing surface and the frozen link never delivers one. Kick it and
        // ask for a frame, the `open_settings` recipe.
        cx.update(|cx| {
            main.update(cx, |_, window, cx| {
                platform::kick_display_link(window);
                cx.notify();
                window.refresh();
            })
            .ok();
        });
        // `ShowCapWindow::show` ends with `sync_macos_dock_visibility` for
        // every window that `activates_dock()`, and Main is one. Scheduled
        // *after* the window is on screen, or the policy would be computed
        // from a still-hidden window. An Accessory app also has no menu bar,
        // so the sync's `cx.activate(true)` is what brings both back.
        cx.update(crate::menus::schedule_dock_sync);
    })
    .detach();
}

/// Re-assert the main window's borderless style mask after an operation that
/// can provoke the macOS 26 mutation (`platform::restore_borderless_style`:
/// AppKit adds `NSMiniaturizableWindowMask` on its own, materializing native
/// buttons over the hand-drawn lights). The reveal path heals in
/// [`show_main_window`], but two flows can re-trigger the mutation while the
/// window is already visible or after that heal ran: the content-protection
/// sharing-type flips around a recording, and the in-process ScreenCaptureKit
/// screenshot sweeps behind the target-picker thumbnails. Idempotent (a read
/// plus a conditional write), so calling it on every such seam is free.
///
/// Deferred, then spawned: callers include the main window's own entity
/// updates, and both the handle probe and the AppKit write must run outside
/// that lease.
pub fn heal_main_window_style(cx: &mut App) {
    if !cx.has_global::<AppWindows>() {
        return;
    }
    let main = cx.global::<AppWindows>().main;
    cx.defer(move |cx| {
        let native = main
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten();
        cx.spawn(async move |_| {
            if let Some(native) = &native {
                platform::restore_borderless_style(native);
            }
        })
        .detach();
    });
}

/// The main window floats above normal windows, so a meeting window opened
/// from it would sit underneath: put the main window away first, the way
/// Settings does, inputs included. Linux keeps them for now.
pub fn hide_main_for_meeting_window(cx: &mut App) {
    if cx.has_global::<AppWindows>() {
        #[cfg(target_os = "linux")]
        {
            offer_main_activation(cx);
            cx.defer(hide_main_window);
        }
        #[cfg(not(target_os = "linux"))]
        cx.defer(hide_main_and_park_camera_preview);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn raise_window_with_token(target: gpui::AnyWindowHandle, token: String, cx: &mut App) {
    cx.spawn(async move |cx| {
        for delay in [0, 150, 400, 1000] {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay))
                .await;
            let token = token.clone();
            if let Err(error) =
                target.update(cx, |_, window, _| window.activate_window_with_token(token))
            {
                tracing::warn!(%error, "the window was gone before it could be raised");
                return;
            }
        }
    })
    .detach();
}

/// Wayland raises an open window only with a token from the window the
/// person used. The main window still has their click here, so it hands its
/// activation on to the meeting window activated next, before it hides.
#[cfg(target_os = "linux")]
fn offer_main_activation(cx: &mut App) {
    let main = cx.global::<AppWindows>().main;
    let offered = main.update(cx, |_, window, _| {
        let active = window.is_window_active();
        if active {
            window.offer_activation();
        }
        active
    });
    tracing::info!(
        offered = offered.unwrap_or(false),
        "main window offers its activation"
    );
}

/// `getCurrentWindow().hide()` -- same rule, same reason.
pub fn hide_main_window(cx: &mut App) {
    hide_main_window_then(cx, || {});
}

/// [`hide_main_window`], then `then` in the same run-loop turn as the hide.
pub(crate) fn hide_main_window_then(cx: &mut App, then: impl FnOnce() + 'static) {
    cx.global_mut::<AppWindows>().main_hidden_by_app = true;
    let main = cx.global::<AppWindows>().main;
    let native = main
        .update(cx, |_, window, cx| {
            #[cfg(not(target_os = "linux"))]
            let _ = cx;
            #[cfg(target_os = "linux")]
            if window.retained_visibility().is_some() {
                match window.set_retained_visibility(false) {
                    Ok(receipt) => observe_visibility(receipt, false, cx),
                    Err(error) => tracing::warn!(%error, "could not hide the main window"),
                }
            } else if let Err(error) = platform::set_x11_window_visible(window, false) {
                tracing::warn!(%error, "could not hide the X11 main window");
            }
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            platform::hide_native(native);
            tracing::info!("main window hidden");
        }
        then();
        cx.update(crate::menus::schedule_dock_sync);
    })
    .detach();
}

/// `MainWindowRecordingStartBehaviour::perform`: Close hides the main window,
/// Minimise sends it to the Dock or taskbar. Linux keeps hiding it, which its
/// clean-capture lease depends on.
fn put_main_window_away_for_recording(cx: &mut App) {
    // The clean capture lease owns visibility through the countdown.
    #[cfg(target_os = "linux")]
    if cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_some_and(|lease| lease.count_after_grant.is_some())
    {
        return;
    }
    #[cfg(any(target_os = "macos", windows))]
    if crate::store::GeneralSettings::load().main_window_recording_start_behaviour
        == crate::store::MainWindowStartBehaviour::Minimise
    {
        minimize_main_window(cx);
        return;
    }
    hide_main_window(cx);
}

/// [`hide_main_window`]'s twin for Minimise. [`show_main_window`] restores
/// the window from the Dock or taskbar.
#[cfg(any(target_os = "macos", windows))]
fn minimize_main_window(cx: &mut App) {
    cx.global_mut::<AppWindows>().main_hidden_by_app = true;
    let main = cx.global::<AppWindows>().main;
    let native = main
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            #[cfg(target_os = "macos")]
            platform::miniaturize_native(native);
            #[cfg(windows)]
            platform::minimize_native(native);
            tracing::info!("main window minimised");
        }
        cx.update(crate::menus::schedule_dock_sync);
    })
    .detach();
}

fn hide_main_and_park_camera_preview(cx: &mut App) {
    hide_main_window(cx);
    park_idle_camera_preview(cx);
}

fn park_idle_camera_preview(cx: &mut App) {
    if !camera_preview_can_be_parked(RecordingSession::global(cx).read(cx).phase) {
        return;
    }

    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _, _| {
        view.suspend_device_restore();
    })
    .ok();
    if let Some(handle) = cx.global::<AppWindows>().camera {
        handle
            .update(cx, |view, _, cx| view.retain_preview(cx))
            .ok();
    }
    close_camera_window(cx);
    release_inputs(cx);
}

/// `Feeds::release_inputs`, except that a Cap Notes note recording or
/// starting keeps the microphone it records from.
fn release_inputs(cx: &mut App) {
    let note_holds_mic = crate::meetings::Meetings::holds_microphone(cx);
    crate::feeds::Feeds::global(cx).update(cx, |feeds, cx| {
        if note_holds_mic {
            feeds.release_inputs_except_note_mic(cx);
        } else {
            feeds.release_inputs(cx);
        }
    });
}

fn camera_preview_can_be_parked(phase: Phase) -> bool {
    matches!(phase, Phase::Idle)
}

pub fn request_close_main(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if clean_capture_pending(cx) {
        cancel_clean_capture_with(false, cx);
        return;
    }
    // Closing the window during the Wayland count stops the start, as
    // closing it during the X11 count does.
    #[cfg(target_os = "linux")]
    if cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_some_and(|lease| lease.counting_after_grant)
    {
        let main: gpui::AnyWindowHandle = cx.global::<AppWindows>().main.into();
        let windows = cx.global_mut::<AppWindows>();
        windows.main_closed_during_count = Some(std::time::Instant::now());
        windows.main_closed_by_user = true;
        if let Some(lease) = windows.clean_capture.as_mut() {
            lease.counting_after_grant = false;
            lease.restore_main_as(false, |handle| handle == main);
        }
        RecordingSession::global(cx).update(cx, |session, cx| session.stop(cx));
        return;
    }
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && RecordingSession::global(cx)
            .read(cx)
            .editor_recording_target()
            .is_some()
    {
        abort_editor_recording_flow(cx);
        return;
    }
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle {
        let main = cx.global::<AppWindows>().main;
        main.update(cx, |view, _, _| {
            view.cancel_deep_link_start();
            view.suspend_device_restore();
        })
        .ok();
    }
    cx.global_mut::<AppWindows>().main_closed_by_user = true;
    hide_main_window(cx);

    // `state.is_recording_active_or_pending()`: everything but Idle.
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        return;
    }

    close_camera_window(cx);
    restore_arranged_windows(cx);
    close_target_overlays(cx);
    // Closing the main window explicitly is not a picker dismissal; a stale
    // flag here would reveal the window the user just closed.
    cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
    release_inputs(cx);
}

/// `RunEvent::Reopen` (`lib.rs:6089-6133`) -- the dock icon clicked while the
/// app runs: focus an editor or the settings window when one is open,
/// otherwise show the main window. (The onboarding arm has no counterpart
/// here, and mode-select is deliberately absent from the focus list over
/// there too.) Registered on the `Application` builder in `main`, with a
/// global guard: the callback can in principle fire before `init` has run.
pub fn handle_dock_reopen(cx: &mut App) {
    if !cx.has_global::<AppWindows>() {
        return;
    }
    let live = cx
        .windows()
        .into_iter()
        .map(|handle| handle.window_id())
        .collect::<HashSet<_>>();
    {
        let windows = cx.global_mut::<AppWindows>();
        windows
            .editors
            .retain(|(_, handle)| live.contains(&handle.window_id()));
        windows.screenshot_editors.retain(|(bundle, handle)| {
            let open = live.contains(&handle.window_id());
            if !open {
                crate::screenshot_canvas::stale_edit::editor_open(bundle, false);
            }
            open
        });
        windows.settings = windows
            .settings
            .filter(|handle| live.contains(&handle.window_id()));
    }
    let windows = cx.global::<AppWindows>();
    if crate::store::should_show_onboarding() {
        if windows.onboarding.is_some() {
            open_onboarding(cx);
            cx.activate(true);
            return;
        }
        open_onboarding(cx);
        cx.activate(true);
        return;
    }
    let candidates = windows
        .editors
        .iter()
        .map(|(_, handle)| gpui::AnyWindowHandle::from(*handle))
        .chain(
            windows
                .screenshot_editors
                .iter()
                .map(|(_, handle)| (*handle).into()),
        )
        .chain(windows.settings.map(Into::into))
        .collect::<Vec<_>>();
    let focus = first_registered_reopen_target(candidates, &live);
    tracing::info!(focus_existing = focus.is_some(), "dock reopen");
    match focus {
        Some(handle) => {
            cx.defer(move |cx| {
                if !cx
                    .windows()
                    .iter()
                    .any(|current| current.window_id() == handle.window_id())
                {
                    handle_dock_reopen(cx);
                    return;
                }
                let native = match handle.update(cx, |_, window, _| platform::native_window(window))
                {
                    Ok(native) => native,
                    Err(error) => {
                        tracing::warn!(%error, "could not focus the registered editor window");
                        return;
                    }
                };
                cx.spawn(async move |_| {
                    if let Some(native) = &native {
                        platform::show_native(native);
                    }
                })
                .detach();
            });
        }
        None => show_main_window(cx),
    }
    cx.activate(true);
}

fn first_registered_reopen_target(
    candidates: impl IntoIterator<Item = gpui::AnyWindowHandle>,
    live: &HashSet<gpui::WindowId>,
) -> Option<gpui::AnyWindowHandle> {
    candidates
        .into_iter()
        .find(|candidate| live.contains(&candidate.window_id()))
}

pub fn open_quality_settings(mode: Mode, cx: &mut App) {
    if mode == Mode::Screenshot {
        return;
    }
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, move |cx| open_quality_settings(mode, cx)) {
        return;
    }
    open_settings(Page::Quality, cx);
    if let Some(handle) = cx.global::<AppWindows>().settings {
        handle
            .update(cx, |view, window, cx| {
                view.show_quality_settings(mode, window, cx);
            })
            .ok();
    }
}

pub(crate) fn refresh_settings(cx: &mut App) {
    if !cx.has_global::<AppWindows>() {
        return;
    }
    if let Some(handle) = cx.global::<AppWindows>().settings {
        handle.update(cx, |_, _, cx| cx.notify()).ok();
    }
}

/// Open the settings window on a page, and hide the main window.
///
/// The header gear in `new-main/index.tsx` is
/// `await commands.showWindow({ Settings: { page: "general" } });
/// getCurrentWindow().hide();` -- both halves, in that order. Must be reached
/// through `cx.defer` from anything inside an entity update: opening a window
/// paints it synchronously and would double-lease the caller.
/// The main window's screenshot mode reads Settings' "After a screenshot"
/// choice and the screenshot shortcuts; Settings calls this after changing
/// either.
pub fn reload_main_screenshot_prefs(cx: &mut App) {
    let Some(main) = cx.try_global::<AppWindows>().map(|windows| windows.main) else {
        return;
    };
    main.update(cx, |view, _, cx| view.reload_screenshot_prefs(cx))
        .ok();
}

/// An open Settings window re-reads the general settings, for a change made
/// from the main window.
pub fn reload_open_settings(cx: &mut App) {
    if let Some(settings) = cx.global::<AppWindows>().settings {
        settings
            .update(cx, |view, _, cx| {
                view.settings = crate::store::GeneralSettings::load();
                cx.notify();
            })
            .ok();
    }
}

/// Settings › Shortcuts at its screenshot shortcuts, with nothing recording:
/// the user picks the slot.
pub fn open_screenshot_shortcuts(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, open_screenshot_shortcuts) {
        return;
    }
    open_settings(Page::Shortcuts, cx);
    cx.defer(move |cx| {
        if let Some(settings) = cx.global::<AppWindows>().settings {
            settings
                .update(cx, |view, window, cx| {
                    view.show_screenshot_shortcuts(window, cx)
                })
                .ok();
        }
    });
}

/// Settings > General at its Recording section: the recording settings
/// popover's More settings.
pub fn open_recording_settings(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, open_recording_settings) {
        return;
    }
    open_settings(Page::General, cx);
    cx.defer(move |cx| {
        if let Some(settings) = cx.global::<AppWindows>().settings {
            settings
                .update(cx, |view, window, cx| {
                    view.show_recording_settings(window, cx)
                })
                .ok();
        }
    });
}

pub fn open_after_capture_settings(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, open_after_capture_settings) {
        return;
    }
    open_settings(Page::General, cx);
    cx.defer(move |cx| {
        if let Some(settings) = cx.global::<AppWindows>().settings {
            settings
                .update(cx, |view, window, cx| view.open_after_capture(window, cx))
                .ok();
        }
    });
}

pub fn open_settings(page: Page, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, move |cx| open_settings(page, cx)) {
        return;
    }
    // A window brought back from the Dock leaves `main_hidden_by_app` set,
    // so the window system is asked as well. Only macOS reads the answer.
    let on_screen = cfg!(target_os = "macos") && main_on_screen(cx);
    let windows = cx.global_mut::<AppWindows>();
    windows.main_showing_before_settings = main_showing_as_settings_opens(
        windows.main_showing_before_settings,
        windows.settings.is_some(),
        windows.main_hidden_by_app,
        windows.main_closed_by_user,
        on_screen,
    );
    if let Some(handle) = cx.global::<AppWindows>().settings {
        raise_settings(handle, page, cx);
        hide_main_and_park_camera_preview(cx);
        return;
    }

    let (bounds, display_id) = opening_window_placement(
        size(
            px(settings_window::SETTINGS_WIDTH),
            px(settings_window::SETTINGS_HEIGHT),
        ),
        cx,
    );

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            // A real titlebar this time, transparent with the buttons moved
            // to (22, 22): `CapWindowId::Settings::traffic_lights_position` is
            // `Some(Some(...))`, which is what keeps the native lights and
            // repositions them. (The main window returns `None` there and
            // hand-draws its own.)
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Cap Settings".into()),
                appears_transparent: true,
                traffic_light_position: Some(settings_window::TRAFFIC_LIGHTS),
            }),
            // A normal window, not a panel: the Tauri Settings window is an
            // ordinary window that activates the dock icon
            // (`activates_dock()`), with no level or Spaces treatment.
            // `WindowKind::Floating` would hide it whenever the app
            // deactivates.
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            // `.resizable(true).maximized(false)`, and `min_inner_size`.
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(fitted_window_min_size(
                size(
                    px(settings_window::SETTINGS_MIN_WIDTH),
                    px(settings_window::SETTINGS_MIN_HEIGHT),
                ),
                bounds,
            )),
            // `builder.transparent(true)` on macOS -- the panes paint, the
            // material shows through the gap.
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| SettingsWindow::new(page, window, cx)),
    );

    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("settings window failed to open: {error:#}");
            return;
        }
    };

    cx.global_mut::<AppWindows>().settings = Some(handle);

    // Read the native handle inside the update; act on it outside.
    let native = handle
        .update(cx, |view, window, cx| {
            platform::kick_display_link(window);
            view.start_enumeration(window, cx);
            // Whatever the page it opened on has to fetch -- the Recordings
            // page's library scan. Started here rather than in
            // `SettingsWindow::new` for the `start_enumeration` reason: a task
            // spawned inside the builder closure never schedules a frame.
            view.page_shown(window, cx);
            view.focus_root(window, cx);
            tracing::info!(
                number = platform::window_number(window),
                "settings window opened"
            );
            platform::native_window(window)
        })
        .ok()
        .flatten();

    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            let kind = platform::install_window_material(
                native,
                settings_window::SETTINGS_MATERIAL_RADIUS,
            );
            match kind {
                Some(kind) => tracing::info!(
                    ?kind,
                    radius = settings_window::SETTINGS_MATERIAL_RADIUS,
                    "installed settings window material"
                ),
                None => tracing::info!("no native window material available for settings"),
            }
            cx.update(|cx| {
                // The main window's install normally gets here first and both
                // windows resolve the same kind; this only fills the global in
                // if the settings window won the race.
                if platform::active_material(cx).is_none() {
                    cx.set_global(platform::WindowMaterial(kind));
                }
            });
        }
        handle
            .update(cx, |_, window, cx| {
                // The unit-3 macOS 26 display-link repair, once the window is
                // actually on screen.
                platform::kick_display_link(window);
                cx.notify();
                window.refresh();
            })
            .ok();
    })
    .detach();

    hide_main_and_park_camera_preview(cx);
}

/// `ShowCapWindow::show` reuses a live window: the page argument
/// re-targets it, and it comes to the front with the keyboard. Showing alone
/// leaves a window already open behind others where it is on Windows, and
/// does nothing on Linux, so it is activated too.
fn raise_settings(handle: WindowHandle<SettingsWindow>, page: Page, cx: &mut App) {
    let native = handle
        .update(cx, |view, window, cx| {
            view.set_page(page, window, cx);
            window.activate_window();
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |_| {
        if let Some(native) = &native {
            platform::show_native(native);
        }
    })
    .detach();
}

/// Close the settings window from our side (Cmd-W). The close button goes
/// through `on_window_should_close` -> [`settings_closed`] instead.
pub fn close_settings(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<AppWindows>().settings.take() {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    restore_after_settings(cx);
}

/// The settings window is going away on its own. `CapWindowId::Settings`'s
/// `Destroyed` arm calls `restore_main_and_target_select_windows`, so the main
/// window comes back -- otherwise closing settings from the gear flow would
/// leave the app with no visible window at all.
pub fn settings_closed(cx: &mut App) {
    tracing::info!("settings window closed");
    cx.global_mut::<AppWindows>().settings.take();
    restore_after_settings(cx);
}

pub fn open_onboarding(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, open_onboarding) {
        return;
    }
    if let Some(handle) = cx.global::<AppWindows>().onboarding {
        let native = handle
            .update(cx, |_, window, _| {
                // `show_native` has nothing to show on Linux: bring the
                // window forward through the window manager instead.
                #[cfg(target_os = "linux")]
                window.activate_window();
                platform::native_window(window)
            })
            .ok()
            .flatten();
        cx.spawn(async move |_| {
            if let Some(native) = &native {
                platform::show_native(native);
            }
        })
        .detach();
        hide_main_and_park_camera_preview(cx);
        return;
    }

    let display = scap_targets::Display::get_containing_cursor();
    let display_id = gpui_display_id(display.as_ref(), cx);
    let bounds = match display_work_area(display.as_ref(), cx) {
        Some(available) => {
            let display_width = display
                .as_ref()
                .and_then(capture_display_bounds)
                .map(|bounds| bounds.size.width)
                .unwrap_or(available.size.width);
            let width = (f32::from(display_width) * 0.58)
                .clamp(onboarding_window::ONBOARDING_WIDTH, 1080.)
                .min((f32::from(available.size.width) - 32.).max(1.));
            let height = (width * 0.72)
                .clamp(onboarding_window::ONBOARDING_HEIGHT, 780.)
                .min((f32::from(available.size.height) - 32.).max(1.));
            Bounds {
                origin: available.center() - point(px(width / 2.), px(height / 2.)),
                size: size(px(width), px(height)),
            }
        }
        None => Bounds::centered(
            display_id,
            size(
                px(onboarding_window::ONBOARDING_WIDTH),
                px(onboarding_window::ONBOARDING_HEIGHT),
            ),
            cx,
        ),
    };

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            titlebar: None,
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: true,
            window_min_size: Some(bounds.size),
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| {
            window.set_window_title("Welcome to Cap");
            cx.new(|cx| OnboardingWindow::new(window, cx))
        },
    );

    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("onboarding window failed to open: {error:#}");
            return;
        }
    };

    cx.global_mut::<AppWindows>().onboarding = Some(handle);
    let native = handle
        .update(cx, |view, window, cx| {
            platform::kick_display_link(window);
            view.focus_root(window, cx);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |_| {
        if let Some(native) = &native {
            let _ = platform::install_window_material(native, 16.);
            platform::show_native(native);
        }
    })
    .detach();
    hide_main_and_park_camera_preview(cx);
    crate::tray::refresh_menu(cx);
    crate::menus::refresh(cx);
}

pub fn onboarding_finished(cx: &mut App) {
    crate::permission_guide::stop(cx);
    if let Some(handle) = cx.global_mut::<AppWindows>().onboarding.take() {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    crate::tray::refresh_menu(cx);
    crate::menus::refresh(cx);
    show_main_window(cx);
}

pub fn close_onboarding(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<AppWindows>().onboarding.take() {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    onboarding_closed(cx);
}

pub fn onboarding_closed(cx: &mut App) {
    crate::permission_guide::stop(cx);
    cx.global_mut::<AppWindows>().onboarding.take();
    crate::tray::refresh_menu(cx);
    crate::menus::refresh(cx);
    if !crate::store::should_show_onboarding() {
        show_main_window(cx);
    }
}

pub fn onboarding_is_open(cx: &App) -> bool {
    cx.has_global::<AppWindows>() && cx.global::<AppWindows>().onboarding.is_some()
}

/// The notes window is going away. Opening it put Cap's window away, so it
/// comes back, the way it does after Settings; not when the user turned that
/// off, closed Cap's window themselves, already brought it back, has Settings
/// open, or a recording keeps it away on purpose.
pub fn notes_closed(cx: &mut App) {
    let wanted = crate::meetings_ui::live::settings(cx)
        .is_none_or(|settings| settings.automation.show_cap_on_close);
    let windows = cx.global::<AppWindows>();
    let reveal = show_cap_after_notes(
        wanted,
        windows.main_hidden_by_app,
        windows.main_closed_by_user,
        windows.settings.is_some(),
        RecordingSession::global(cx).read(cx).phase == Phase::Idle,
    );
    if reveal {
        show_main_window(cx);
    } else {
        crate::menus::schedule_dock_sync(cx);
    }
}

fn show_cap_after_notes(
    wanted: bool,
    main_hidden_by_app: bool,
    main_closed_by_user: bool,
    settings_open: bool,
    idle: bool,
) -> bool {
    wanted && main_hidden_by_app && !main_closed_by_user && !settings_open && idle
}

fn restore_after_settings(cx: &mut App) {
    // A Shortcuts row may have been recording when the window went away.
    crate::hotkeys::resume(cx);
    // Settings opened over the notes hands back to the notes; Cap's window
    // returns when they close (`notes_closed`).
    let notes_open = cx
        .try_global::<crate::meetings_ui::MeetingWindows>()
        .is_some_and(|windows| windows.documents.is_some());
    let windows = cx.global::<AppWindows>();
    let reveal = reveal_main_after_settings_close(
        notes_open,
        RecordingSession::global(cx).read(cx).phase == Phase::Idle,
        windows.main_closed_by_user,
        windows.main_showing_before_settings,
        windows.editors.len(),
        windows.screenshot_editors.len(),
    );
    if reveal {
        show_main_window(cx);
        return;
    }
    // `sync_macos_dock_visibility` still has to run: a dock-activating window
    // just went away and nothing else scheduled the sync.
    crate::menus::schedule_dock_sync(cx);
}

/// Whether the main window counts as on screen for the Settings window that
/// is opening: the app did not put it away, or the window system shows it.
/// A Settings window that is already open has hidden it, so its first answer
/// stands unless the main window was brought back since.
fn main_showing_as_settings_opens(
    noted: bool,
    settings_open: bool,
    main_hidden_by_app: bool,
    main_closed_by_user: bool,
    on_screen: bool,
) -> bool {
    let showing = on_screen || (!main_hidden_by_app && !main_closed_by_user);
    if settings_open && !showing {
        noted
    } else {
        showing
    }
}

/// Closing Settings brings the main window back, so the gear flow never ends
/// with no window at all. Not while recording: the main window is
/// deliberately hidden then, and the session observer brings it back when
/// the recording ends. Not over a video editor it was not covering when
/// Settings opened: it floats above the editor, and the editor's own close
/// brings it back. With a screenshot editor open the old answer stands,
/// since nothing else brings the camera preview back beside it. Only macOS
/// takes the editor rule so far: it is the one platform it was checked on.
fn reveal_main_after_settings_close(
    notes_open: bool,
    idle: bool,
    main_closed_by_user: bool,
    main_showing_before_settings: bool,
    video_editors: usize,
    screenshot_editors: usize,
) -> bool {
    let wanted = !notes_open && idle && !main_closed_by_user;
    if cfg!(target_os = "macos") {
        wanted && (main_showing_before_settings || video_editors == 0 || screenshot_editors > 0)
    } else {
        wanted
    }
}

// -- Mode select ------------------------------------------------------------

#[cfg(target_os = "linux")]
fn retry_open_mode_select(cx: &mut App) {
    let _ = open_mode_select(cx);
}

/// Open the 580x340 mode picker, and hide the main window.
///
/// `ShowCapWindow::ModeSelect` hides Main first (`windows.rs:2083-2085`) and
/// its `Destroyed` arm brings it back, exactly like Settings. Returns false if
/// the window could not be opened, which is the main window's cue to fall back
/// to its in-body mode-info panel.
///
/// Must be reached through `cx.defer` from inside an entity update: opening a
/// window paints it synchronously and would double-lease the caller.
pub fn open_mode_select(cx: &mut App) -> bool {
    if RecordingSession::global(cx)
        .read(cx)
        .editor_recording_target()
        .is_some()
    {
        return false;
    }
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, retry_open_mode_select) {
        return false;
    }
    let main = cx.global::<AppWindows>().main;
    let mode = main
        .update(cx, |view, _window, cx| view.effective_mode(cx))
        .unwrap_or(Mode::Instant);

    if let Some(handle) = cx.global::<AppWindows>().mode_select {
        // A live window is reused, re-reading the mode the way a re-shown
        // webview re-reads the options store.
        let native = handle
            .update(cx, |view, window, cx| {
                view.set_mode(mode, cx);
                // `show_native` has nothing to show on Linux: bring the
                // window forward through the window manager instead.
                #[cfg(target_os = "linux")]
                window.activate_window();
                platform::native_window(window)
            })
            .ok()
            .flatten();
        cx.spawn(async move |_| {
            if let Some(native) = &native {
                platform::show_native(native);
            }
        })
        .detach();
        hide_main_window(cx);
        return true;
    }

    let (bounds, display_id) = opening_window_placement(
        size(
            px(mode_select_window::MODE_SELECT_WIDTH),
            px(mode_select_window::MODE_SELECT_HEIGHT),
        ),
        cx,
    );

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            // `traffic_lights_position` has no ModeSelect arm, so it takes the
            // `_ => Some(None)` catch-all: the native buttons stay where AppKit
            // puts them and only the title is hidden (`hidden_title(true)` +
            // `TitleBarStyle::Overlay`).
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Cap Mode Selection".into()),
                appears_transparent: true,
                traffic_light_position: mode_select_window::TRAFFIC_LIGHTS,
            }),
            // An ordinary window that activates the dock icon
            // (`activates_dock()` lists ModeSelect); no level or Spaces
            // treatment, and no always-on-top (that is Upgrade's).
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            // `.resizable(false).maximized(false).maximizable(false)`, with
            // `min_inner_size == inner_size`.
            is_resizable: false,
            is_minimizable: true,
            // Not in `is_transparent()`'s list: this window is opaque and
            // paints its own `bg-gray-1`, with no native material behind it
            // (`applyMacOSWindowMaterial` runs in the `(window-chrome)` layout,
            // which this route is not part of).
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| ModeSelectWindow::new(mode, window, cx)),
    );

    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("mode select window failed to open: {error:#}");
            return false;
        }
    };

    cx.global_mut::<AppWindows>().mode_select = Some(handle);
    handle
        .update(cx, |view, window, cx| {
            platform::kick_display_link(window);
            view.focus_root(window, cx);
            tracing::info!(
                number = platform::window_number(window),
                "mode select window opened"
            );
        })
        .ok();

    hide_main_window(cx);
    true
}

/// The mode select window is going away: same `Destroyed` arm as Upgrade,
/// which calls `restore_main_and_target_select_windows`.
pub fn mode_select_closed(cx: &mut App) {
    cx.global_mut::<AppWindows>().mode_select.take();
    restore_after_settings(cx);
}

/// Click a mode card in the open mode select window (harness path for
/// `CAP_GPUI_AUTO_MODE_SELECT=<mode>`; synthetic clicks are dropped).
pub fn choose_mode_in_mode_select(mode: Mode, cx: &mut App) {
    let Some(handle) = cx.global::<AppWindows>().mode_select else {
        return;
    };
    handle
        .update(cx, |view, window, cx| {
            view.choose(mode, cx);
            window.refresh();
        })
        .ok();
}

/// `handleModeChange`: the recording option, then `setRecordingMode`. Every
/// mode affordance -- the main window's pill, its info panel, and the mode
/// select window -- lands here.
pub fn set_recording_mode(mode: Mode, cx: &mut App) {
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _window, cx| view.set_mode(mode, cx))
        .ok();
    // Open overlays label their start button with the mode.
    refresh_target_overlays(cx);
}

/// Quick Capture switched its area picker from `before` in place: the
/// overlays take the new mode's level, and the camera follows the selection
/// only while the picker records, as a re-armed picker would.
pub fn area_picker_mode_changed(before: Mode, cx: &mut App) {
    let after = TargetSelect::global(cx).read(cx).recording_mode;
    if after == before {
        return;
    }
    if rearm_changes_level(before, after) {
        lower_target_overlays(false, cx);
    }
    if after == Mode::Screenshot {
        revert_camera_park(cx);
        let _ = prepare_screen_for_picker(cx);
        crate::desktop_icons::picker_opened(cx);
        #[cfg(target_os = "macos")]
        clear_captures_for_picker(cx);
        picker_screen_ready(cx);
        crate::screenshot_output::prime_shutter();
    } else {
        if before == Mode::Screenshot {
            CaptureTurn::advance(cx);
            crate::capture_overlay::clear_frozen(cx);
            crate::desktop_icons::picker_left_screenshot(cx);
            restore_cards_for_recording_picker(cx);
        }
        arm_camera_park(TargetType::Area, cx);
        let overlays: Vec<_> = cx
            .global::<AppWindows>()
            .overlays
            .iter()
            .map(|(_, handle)| *handle)
            .collect();
        for handle in overlays {
            handle
                .update(cx, |view, _, cx| view.follow_area_with_camera(cx))
                .ok();
        }
    }
    cx.spawn(async move |cx| raise_camera_above_overlays(cx))
        .detach();
}

// -- Teleprompter -----------------------------------------------------------

/// Open (or re-show) the teleprompter -- `openTeleprompter()` in
/// `utils/teleprompter.ts`, which reuses a live window with
/// `unminimize()`/`show()`/`setFocus()` and otherwise builds a new one.
pub fn open_teleprompter(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, open_teleprompter) {
        return;
    }
    if let Some(handle) = cx.global::<AppWindows>().teleprompter {
        let native = handle
            .update(cx, |_, window, _| {
                // `show_native` has nothing to show on Linux: bring the
                // window forward through the window manager instead.
                #[cfg(target_os = "linux")]
                window.activate_window();
                platform::native_window(window)
            })
            .ok()
            .flatten();
        cx.spawn(async move |_| {
            if let Some(native) = &native {
                platform::show_native(native);
            }
        })
        .detach();
        return;
    }

    let (bounds, display_id) = opening_window_placement(
        size(
            px(teleprompter_window::TELEPROMPTER_WIDTH),
            px(teleprompter_window::TELEPROMPTER_HEIGHT),
        ),
        cx,
    );

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            // `decorations: true`, `titleBarStyle: "overlay"`, `hiddenTitle:
            // true`, `trafficLightPosition: (14, 14)` -- the real AppKit
            // buttons, moved, as on the settings window.
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Cap Teleprompter".into()),
                appears_transparent: true,
                traffic_light_position: Some(teleprompter_window::TRAFFIC_LIGHTS),
            }),
            #[cfg(target_os = "macos")]
            kind: WindowKind::Floating,
            #[cfg(not(target_os = "macos"))]
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            // `resizable: true`, `minWidth: 420, minHeight: 220`.
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(fitted_window_min_size(
                size(
                    px(teleprompter_window::TELEPROMPTER_MIN_WIDTH),
                    px(teleprompter_window::TELEPROMPTER_MIN_HEIGHT),
                ),
                bounds,
            )),
            // `transparent: true`, `shadow: true`: the shell paints a tint and
            // the material shows through.
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| TeleprompterWindow::new(window, cx)),
    );

    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("teleprompter window failed to open: {error:#}");
            return;
        }
    };

    cx.global_mut::<AppWindows>().teleprompter = Some(handle);

    // `commands.refreshWindowContentProtection()` on open
    // (`src/utils/teleprompter.ts:26,38,64`): a window that appears *after* the
    // capture started missed `begin_recording`'s pass, and its id can no longer
    // join the content filter -- the sharing type is the only lever left.
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        set_teleprompter_content_protection(true, cx);
    }

    let opened = handle
        .update(cx, |view, window, cx| {
            // `commands.setTeleprompterWindowLevel(true)` -- level 101, and the
            // `visibleOnAllWorkspaces` half.
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: platform::teleprompter_level(),
                    join_all_spaces: true,
                    // `shadow: true` in the window options.
                    shadow: true,
                },
            );
            view.focus_root(window, cx);
            tracing::info!(
                number = platform::window_number(window),
                level = platform::teleprompter_level(),
                "teleprompter window opened"
            );
            (platform::native_window(window), view.window_alpha())
        })
        .ok();

    let Some((native, alpha)) = opened else {
        return;
    };
    // The opacity effect's first run on X11, once the window manager has
    // taken the window: a property set before then does not survive it.
    #[cfg(target_os = "linux")]
    cx.spawn(async move |cx| {
        for _ in 0..30 {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            // Read the setting on every try, so a slider change made while
            // this waits for the frame is not undone.
            let framed = handle
                .update(cx, |view, window, _| {
                    teleprompter_window::set_x11_opacity(window, view.window_alpha())
                })
                .unwrap_or(true);
            if framed {
                break;
            }
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            // `applyMacOSWindowMaterial("teleprompter")`: radius 22 on glass.
            let kind = platform::install_window_material(
                native,
                teleprompter_window::TELEPROMPTER_MATERIAL_RADIUS,
            );
            match kind {
                Some(kind) => tracing::info!(
                    ?kind,
                    radius = teleprompter_window::TELEPROMPTER_MATERIAL_RADIUS,
                    "installed teleprompter window material"
                ),
                None => tracing::info!("no native window material available for the teleprompter"),
            }
            // The opacity effect's first run.
            let applied = platform::set_window_alpha(native, alpha);
            tracing::info!(requested = alpha, applied, "teleprompter window alpha");
            cx.update(|cx| {
                if platform::active_material(cx).is_none() {
                    cx.set_global(platform::WindowMaterial(kind));
                }
            });
        }
        handle
            .update(cx, |_, window, cx| {
                platform::kick_display_link(window);
                cx.notify();
                window.refresh();
            })
            .ok();
    })
    .detach();
}

/// Type into the open teleprompter (harness path for
/// `CAP_GPUI_AUTO_TELEPROMPTER=<script>`; synthetic key events are dropped
/// without Accessibility, and this drives the same `edit_script` the key
/// handler does, debounced write included).
pub fn type_into_teleprompter(text: String, cx: &mut App) {
    let Some(handle) = cx.global::<AppWindows>().teleprompter else {
        return;
    };
    handle
        .update(cx, |view, window, cx| {
            view.type_script(&text, window, cx);
            window.refresh();
        })
        .ok();
}

/// Drive the teleprompter's play button (harness path for
/// `CAP_GPUI_AUTO_PLAY=1`). Only meaningful once the window has painted --
/// the scrollable height does not exist before that.
pub fn play_teleprompter(cx: &mut App) {
    let Some(handle) = cx.global::<AppWindows>().teleprompter else {
        return;
    };
    handle
        .update(cx, |view, window, cx| {
            view.toggle_playback(window, cx);
            tracing::info!(playing = view.is_playing(), "teleprompter playback toggled");
            window.refresh();
        })
        .ok();
}

/// The teleprompter closed itself. Nothing to restore: unlike ModeSelect and
/// Settings this window never hid the main one.
pub fn teleprompter_closed(cx: &mut App) {
    cx.global_mut::<AppWindows>().teleprompter.take();
}

/// `apply_content_protection`: `setSharingType: None` while a capture is
/// running, back to `ReadOnly` when it stops. `window_capture_excluded` returns
/// true for the teleprompter's title unconditionally, so this window needs no
/// settings lookup -- but the gating on an active recording is theirs, and the
/// reason is in the comment above `capture_exclusion_hides_ui`: a permanently
/// excluded window is invisible on capture-based displays.
fn set_teleprompter_content_protection(hidden: bool, cx: &mut App) {
    let Some(handle) = cx.global::<AppWindows>().teleprompter else {
        return;
    };
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    cx.spawn(async move |_| {
        if let Some(native) = &native {
            let sharing = platform::set_window_capture_hidden(native, hidden);
            tracing::info!(hidden, sharing, "teleprompter content protection");
        }
    })
    .detach();
}

/// The teleprompter's native window number, for capture exclusion.
fn teleprompter_window_number(cx: &mut App) -> Option<isize> {
    let handle = cx.global::<AppWindows>().teleprompter?;
    handle
        .update(cx, |_, window, _| platform::window_number(window))
        .ok()
        .flatten()
}

/// What the main window is asking the overlays to show.
#[derive(Clone)]
pub struct OverlayRequest {
    pub mode: TargetType,
    pub recording_mode: Mode,
    /// Restrict the overlays to one display. The Tauri command takes the same
    /// two narrowing inputs (`focused_target`, `specific_display_id`): a
    /// display picked from the main window's dropdown, or the display the
    /// picked window lives on.
    pub display: Option<DisplayId>,
    /// A window picked in the main window: the overlay pins its highlight to
    /// that window instead of following the cursor, the way the Tauri poll
    /// substitutes `focused_target`'s window for `get_topmost_at_cursor`.
    pub pinned_window: Option<scap_targets::WindowId>,
}

/// Everything the overlay needs about a pinned window, resolved once when the
/// overlays open. Cheap enough for the main thread (one window-list walk); the
/// cursor probe does the same work on the background executor because it does
/// it every 80ms.
fn resolve_window(id: &scap_targets::WindowId) -> Option<HoveredWindow> {
    HoveredWindow::from_window(&scap_targets::Window::from_id(id)?)
}

fn pinned_window_resolution_matches(
    requested: Option<&scap_targets::WindowId>,
    resolved: Option<&scap_targets::WindowId>,
) -> bool {
    requested.is_none_or(|requested| resolved.is_some_and(|resolved| requested == resolved))
}

/// An area screenshot never inherits a selection: re-arming one over an open
/// Area picker (the Screenshot Area hotkey or tray item while a recording-mode
/// area is drawn) reopens the overlays empty instead of keeping that crop.
/// https://github.com/CapSoftware/Cap/issues/2432
fn reopens_overlays(
    armed: Option<TargetType>,
    mode: TargetType,
    recording_mode: Mode,
    committed_area: bool,
) -> bool {
    armed != Some(mode)
        || (mode == TargetType::Area && (recording_mode == Mode::Screenshot || committed_area))
}

/// Overlays kept across a re-arm keep the level they opened at; switching
/// between a screenshot picker and a recording picker changes that level.
fn rearm_changes_level(armed: Mode, requested: Mode) -> bool {
    (armed == Mode::Screenshot) != (requested == Mode::Screenshot)
}

pub(crate) fn reject_unavailable_window(cx: &mut App) {
    dismiss_target_overlays(cx);
    RecordingSession::global(cx).update(cx, |session, cx| {
        session.error = Some(tr::dialog::capture::window_unavailable().into());
        cx.notify();
    });
}

/// Open (or re-target) the fullscreen overlays.
///
/// A mode change tears the old windows down first: the overlay carries
/// per-mode state -- an area selection above all -- and re-opening is both
/// cheaper to reason about and what the Tauri flow does (the webviews are
/// recreated with a new `targetMode` query parameter).
pub fn open_target_overlays(request: OverlayRequest, cx: &mut App) {
    #[cfg(target_os = "linux")]
    let deferred_request = request.clone();
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, move |cx| {
        open_target_overlays(deferred_request.clone(), cx)
    }) {
        return;
    }
    #[cfg(target_os = "linux")]
    if request.mode == TargetType::Window
        && request.recording_mode == Mode::Screenshot
        && uses_wayland()
    {
        crate::screenshot::take_wayland_window_screenshot(cx);
        return;
    }
    #[cfg(target_os = "linux")]
    if crate::screenshot::permission_for_picker(request.clone(), cx) {
        return;
    }
    // The last try's failure notice would be in the picker's frozen grab.
    #[cfg(target_os = "linux")]
    crate::text_capture::close_capture_failed(cx);
    crate::capture_overlay::entry_begin(request.recording_mode, cx);
    crate::capture_overlay::prefetch_window_stacks(request.mode, request.recording_mode, cx);
    let reopen = request.clone();
    let screenshot = request.recording_mode == Mode::Screenshot;
    let prepared = if screenshot {
        prepare_screen_for_picker(cx)
    } else {
        CaptureTurn::advance(cx);
        PreparedScreen::default()
    };
    if crate::capture_overlay::freeze_first(
        request.mode,
        request.recording_mode,
        move |cx| {
            (
                hide_main_for_picker(cx)
                    | prepared.cleared
                    | crate::pinned_screenshots::hide_chrome_for_picker(cx)
                    | crate::controls_window::hide_for_picker(cx),
                prepared.icons_painted,
            )
        },
        move |cx| open_target_overlays(reopen, cx),
        cx,
    ) {
        return;
    }
    crate::capture_overlay::entry_mark("overlays opening", cx);
    let opened = open_overlays_core(request, cx);
    if screenshot {
        if opened {
            crate::desktop_icons::picker_opened(cx);
            // Cap's own windows go as the picker shows, in the same turn.
            #[cfg(target_os = "macos")]
            clear_captures_for_picker(cx);
        }
        picker_screen_ready(cx);
    } else if opened {
        crate::capture_history::close_now(cx);
    }
    if !opened {
        reject_unavailable_window(cx);
        return;
    }
    crate::capture_overlay::entry_mark("overlays opened", cx);
    if screenshot {
        crate::screenshot_output::prime_shutter();
    }
    hide_main_for_picker(cx);
}

/// What [`prepare_screen_for_picker`] did, for the freeze grab.
#[derive(Default)]
struct PreparedScreen {
    /// Something was on screen and went away: let the compositor catch up.
    cleared: bool,
    /// Resolves once the desktop icons are covered.
    icons_painted: Option<flume::Receiver<()>>,
}

/// The one ordered step before any screenshot picker shows or freezes the
/// screen: screenshot cards, the Studio stack and the history band go away,
/// and the desktop icons hide when "while capturing" is on. The icons are
/// held as a capture until the overlays are up ([`picker_screen_ready`]),
/// so they stay hidden through the freeze grab. Pins stay. A picker that
/// re-enters after its freeze finds this already done.
fn prepare_screen_for_picker(cx: &mut App) -> PreparedScreen {
    CaptureTurn::advance(cx);
    captures_taken_over(cx);
    if cx.try_global::<PickerIconsHeld>().is_some_and(|held| held.0) {
        return PreparedScreen::default();
    }
    // macOS leaves Cap's own windows out of the freeze grab and puts them
    // away as the picker shows; elsewhere they leave before the grab.
    #[cfg(target_os = "macos")]
    let cleared = {
        exclude_captures_from_grab(cx);
        false
    };
    #[cfg(not(target_os = "macos"))]
    let cleared = clear_captures_for_picker(cx);
    let hides_icons = crate::desktop_icons::hide_while_capturing();
    let icons_painted = if hides_icons {
        cx.default_global::<PickerIconsHeld>().0 = true;
        crate::desktop_icons::begin_capture(cx)
    } else {
        None
    };
    PreparedScreen {
        cleared: cleared || icons_painted.is_some(),
        icons_painted,
    }
}

/// The screenshot cards, History and the Studio stack on screen now.
fn capture_ui_windows(cx: &App) -> Vec<gpui::AnyWindowHandle> {
    crate::screenshot_card::windows_on_screen(cx)
        .into_iter()
        .chain(crate::capture_history::windows_on_screen(cx))
        .chain(crate::recordings_overlay::windows_on_screen(cx))
        .collect()
}

/// The freeze grab (and the area picker's glass) leave Cap's own windows
/// out until the picker is up; [`picker_screen_ready`] ends it.
#[cfg(target_os = "macos")]
fn exclude_captures_from_grab(cx: &mut App) {
    let numbers: Vec<u32> = capture_ui_windows(cx)
        .into_iter()
        .filter_map(|handle| {
            handle
                .update(cx, |_, window, _| platform::window_number(window))
                .ok()
                .flatten()
        })
        .filter_map(|number| u32::try_from(number).ok())
        .collect();
    crate::overlay_backdrop::exclude_from_grabs(numbers);
}

/// The picker is up (or could not open): it now keeps the icons hidden on
/// its own, so the hold [`prepare_screen_for_picker`] took is let go.
fn picker_screen_ready(cx: &mut App) {
    crate::pinned_screenshots::release_picker_hold(cx);
    crate::controls_window::release_picker_hold(cx);
    crate::overlay_backdrop::exclude_from_grabs(Vec::new());
    if cx.try_global::<PickerIconsHeld>().is_some_and(|held| held.0) {
        cx.global_mut::<PickerIconsHeld>().0 = false;
        crate::desktop_icons::end_capture(cx);
    }
}

/// Whether [`prepare_screen_for_picker`] is holding the desktop icons hidden
/// for a picker that has not opened yet.
#[derive(Default)]
struct PickerIconsHeld(bool);

impl Global for PickerIconsHeld {}

/// Whether the screenshot picker took the capture history band down, so a
/// cancel can bring it back.
#[derive(Default)]
struct PickerClearedHistory(bool);

impl Global for PickerClearedHistory {}

/// Hides the screenshot cards, the Studio stack and the capture history band
/// for a screenshot picker. True when something was on screen.
fn clear_captures_for_picker(cx: &mut App) -> bool {
    // Ordered out at once, with no gpui borrow held, so they leave in the
    // same turn as the picker shows rather than when their windows close.
    let natives: Vec<platform::NativeWindow> = capture_ui_windows(cx)
        .into_iter()
        .filter_map(|handle| {
            handle
                .update(cx, |_, window, _| platform::native_window(window))
                .ok()
                .flatten()
        })
        .collect();
    let studio =
        crate::recordings_overlay::hide_for(crate::recordings_overlay::Capture::Screenshot, cx);
    let cards = crate::screenshot_card::hide_for(crate::screenshot_card::Capture::Screenshot, cx);
    let history = crate::capture_history::close_now(cx);
    if history {
        cx.default_global::<PickerClearedHistory>().0 = true;
    }
    if cfg!(target_os = "macos") && !natives.is_empty() {
        cx.spawn(async move |_| {
            for native in &natives {
                platform::hide_native(native);
            }
        })
        .detach();
    }
    studio || cards || history
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CaptureTurn(u64);

impl Global for CaptureTurn {}

impl CaptureTurn {
    fn advance(cx: &mut App) {
        let turn = cx.default_global::<Self>();
        turn.0 = turn.0.wrapping_add(1);
        crate::text_capture::close_reading(cx);
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn begin_wait(cx: &mut App) -> Self {
        Self::advance(cx);
        Self::current(cx)
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn resume(self, cx: &mut App, next: impl FnOnce(&mut App)) {
        if self.is_current(cx) {
            next(cx);
        }
    }

    pub(crate) fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub(crate) fn is_current(self, cx: &App) -> bool {
        self == Self::current(cx)
    }

    pub(crate) fn restore_after_text_grab(self, pickerless: bool, cx: &mut App) {
        let main_still_away = pickerless && pickerless_capture_finished(cx);
        if !self.is_current(cx) || !cx.global::<AppWindows>().overlays.is_empty() {
            return;
        }
        restore_captures_after_capture(cx);
        if main_still_away {
            return;
        }
        let windows = cx.global_mut::<AppWindows>();
        let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
        let was_visible = std::mem::take(&mut windows.main_visible_before_picker);
        if hidden && was_visible && RecordingSession::global(cx).read(cx).phase == Phase::Idle {
            show_main_window(cx);
        }
    }
}

/// A picker capture that another feature finishes itself (Capture Text) puts
/// back what the picker cleared, as `screenshot_finished` does.
pub fn restore_captures_after_capture(cx: &mut App) {
    crate::recordings_overlay::screenshot_captured(None, cx);
    crate::screenshot_card::show_after(crate::screenshot_card::Capture::Screenshot, cx);
    take_picker_cleared_history(cx);
}

fn restore_cards_for_recording_picker(cx: &mut App) {
    crate::recordings_overlay::show_after(crate::recordings_overlay::Capture::Screenshot, cx);
    crate::screenshot_card::show_after(crate::screenshot_card::Capture::Screenshot, cx);
}

/// A cancelled screenshot picker puts back what it cleared.
fn restore_captures_after_cancel(cx: &mut App) {
    restore_cards_for_recording_picker(cx);
    if take_picker_cleared_history(cx) {
        crate::capture_history::open(cx);
    }
}

fn take_picker_cleared_history(cx: &mut App) -> bool {
    cx.try_global::<PickerClearedHistory>().is_some_and(|cleared| cleared.0)
        && std::mem::take(&mut cx.global_mut::<PickerClearedHistory>().0)
}

/// `pickerActive && !hasHidden && !recording` -> `getCurrentWindow().hide()`
/// (`new-main/index.tsx:2024-2028`): the picker owns the screen; the main
/// window would otherwise float above the overlays at level 100. True when
/// it was on screen.
fn hide_main_for_picker(cx: &mut App) -> bool {
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        return false;
    }
    let main = cx.global::<AppWindows>().main;
    #[cfg(target_os = "linux")]
    let visible = main
        .update(cx, |_, window, _| {
            picker_main_visibility(window.retained_visibility(), || {
                x11_window_visible(window).ok()
            })
        })
        .unwrap_or(true);
    #[cfg(not(target_os = "linux"))]
    let visible = main
        .update(cx, |_, window, _| platform::window_is_visible(window))
        .unwrap_or(true);
    let windows = cx.global_mut::<AppWindows>();
    let already_hidden = windows.main_hidden_for_picker;
    windows.main_visible_before_picker = picker_start_visibility(
        windows.main_hidden_for_picker,
        windows.main_visible_before_picker,
        visible,
    );
    windows.main_hidden_for_picker = true;
    hide_main_window(cx);
    visible && !already_hidden
}

/// Captures with no picker before them that are still being taken while the
/// main window is away for them: it comes back after the last one.
#[derive(Default)]
struct PickerlessCaptures(u32);
impl Global for PickerlessCaptures {}

/// A capture with no picker before it (Display from a shortcut or the menu,
/// Previous Area): the main window leaves the screen as a picker would have
/// taken it away, and [`screenshot_finished`] puts it back. True when it was
/// on screen, so the capture settles for it as it does for the overlays.
fn hide_main_for_pickerless_capture(cx: &mut App) -> bool {
    let main_away = cx.global::<AppWindows>().main_hidden_for_picker;
    if cx
        .try_global::<PickerlessCaptures>()
        .is_some_and(|pending| pending.0 > 0)
    {
        if main_away {
            cx.global_mut::<PickerlessCaptures>().0 += 1;
            return true;
        }
        cx.global_mut::<PickerlessCaptures>().0 = 0;
    }
    if main_away || !main_on_screen(cx) {
        return false;
    }
    let hidden = hide_main_for_picker(cx);
    if hidden {
        cx.default_global::<PickerlessCaptures>().0 = 1;
    }
    hidden
}

/// One capture is done: true while another that keeps the main window away
/// is still being taken.
fn pickerless_capture_finished(cx: &mut App) -> bool {
    let Some(pending) = cx
        .try_global::<PickerlessCaptures>()
        .map(|pending| pending.0)
    else {
        return false;
    };
    let left = pending.saturating_sub(1);
    cx.global_mut::<PickerlessCaptures>().0 = left;
    left > 0
}

/// Whether the main window is showing, asked of the window system on every
/// platform: a closed one is left alone.
pub(crate) fn main_on_screen(cx: &mut App) -> bool {
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |_, window, _| {
        #[cfg(target_os = "linux")]
        return window
            .retained_visibility()
            .unwrap_or_else(|| x11_window_visible(window).unwrap_or(false));
        #[cfg(not(target_os = "linux"))]
        platform::window_is_visible(window)
    })
    .unwrap_or(false)
}

/// The editor's record modal opening the same picker
/// (`openTargetMode` / `selectDisplayTarget` / `selectWindowTarget`,
/// `ClipsSidebar.tsx:447-501`): identical overlays, but the window that hides
/// for them is the *editor* -- `hideEditorForPicker` -- and the dismissal
/// bookkeeping runs against [`AppWindows::editor_hidden_for_picker`] instead
/// of the main window's flag, so cancelling reveals the editor and starting
/// hands the foreground to the bar.
///
/// Must be reached through `cx.defer` from anything inside an entity update,
/// same as [`open_target_overlays`].
pub fn open_editor_target_overlays(editor_path: PathBuf, request: OverlayRequest, cx: &mut App) {
    #[cfg(target_os = "linux")]
    let deferred_editor_path = editor_path.clone();
    #[cfg(target_os = "linux")]
    let deferred_request = request.clone();
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, move |cx| {
        open_editor_target_overlays(deferred_editor_path.clone(), deferred_request.clone(), cx);
    }) {
        return;
    }
    // A live recording keeps its own picker semantics; the modal's actions
    // are guarded on Idle already, so this is the belt-and-braces the Tauri
    // backend has in `set_pending_recording`.
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        return;
    }

    #[cfg(target_os = "linux")]
    {
        let reopen_path = editor_path.clone();
        let reopen_request = request.clone();
        if crate::screenshot::permission_for_picker_with(
            request.clone(),
            move |cx| {
                if RecordingSession::global(cx)
                    .read(cx)
                    .editor_recording_target()
                    .as_ref()
                    == Some(&reopen_path)
                {
                    open_editor_target_overlays(reopen_path, reopen_request, cx);
                }
            },
            cx,
        ) {
            return;
        }
    }

    let hide_path = editor_path.clone();
    let reopen_path = editor_path.clone();
    let reopen_request = request.clone();
    if crate::capture_overlay::freeze_first(
        request.mode,
        request.recording_mode,
        move |cx| {
            let key = editor_key(&hide_path);
            let mut cleared = false;
            if cx.global::<AppWindows>().editor_hidden_for_picker.as_ref() != Some(&key) {
                cx.global_mut::<AppWindows>().editor_hidden_for_picker = Some(key.clone());
                hide_editor_window(&key, cx);
                cleared = true;
            }
            if main_on_screen(cx) {
                hide_main_window(cx);
                cleared = true;
            }
            (cleared, None)
        },
        move |cx| {
            if RecordingSession::global(cx)
                .read(cx)
                .editor_recording_target()
                .as_ref()
                == Some(&reopen_path)
            {
                open_editor_target_overlays(reopen_path, reopen_request, cx);
            } else {
                let key = editor_key(&reopen_path);
                if cx.global::<AppWindows>().editor_hidden_for_picker.as_ref() == Some(&key) {
                    cx.global_mut::<AppWindows>().editor_hidden_for_picker = None;
                    reveal_editor_window(&key, None, cx);
                }
            }
        },
        cx,
    ) {
        return;
    }

    if !open_overlays_core(request, cx) {
        reject_unavailable_window(cx);
        return;
    }

    let key = editor_key(&editor_path);
    if cx.global::<AppWindows>().editor_hidden_for_picker.as_ref() != Some(&key) {
        cx.global_mut::<AppWindows>().editor_hidden_for_picker = Some(key.clone());
        hide_editor_window(&key, cx);
    }
    hide_main_window(cx);
}

pub fn open_editor_recording_main(editor_path: PathBuf, cx: &mut App) {
    let session = RecordingSession::global(cx);
    if session.read(cx).phase != Phase::Idle
        || session.read(cx).editor_recording_target().as_ref() != Some(&editor_path)
    {
        return;
    }
    let key = editor_key(&editor_path);
    if editor_window_handle(&key, cx).is_none() {
        abort_editor_recording_flow(cx);
        return;
    }
    crate::library::release_fresh_blank(&key, cx);
    close_target_overlays(cx);
    cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
    cx.global_mut::<AppWindows>().editor_hidden_for_picker = Some(key.clone());
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _, cx| {
        view.cancel_deep_link_start();
        view.show_recorder(cx);
        view.clear_target(cx);
        cx.notify();
    })
    .ok();
    hide_editor_window(&key, cx);
    show_main_window(cx);
}

fn open_overlays_core(request: OverlayRequest, cx: &mut App) -> bool {
    let pinned = request.pinned_window.as_ref().and_then(resolve_window);
    if request.mode == TargetType::Window
        && !pinned_window_resolution_matches(
            request.pinned_window.as_ref(),
            pinned.as_ref().map(|window| &window.id),
        )
    {
        tracing::warn!(window = ?request.pinned_window, "selected window could not be resolved");
        return false;
    }

    let select = TargetSelect::global(cx);
    let committed_area = request.mode == TargetType::Area
        && RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && committed_area_overlay(cx).is_some();
    let reopen = reopens_overlays(
        select.read(cx).mode,
        request.mode,
        request.recording_mode,
        committed_area,
    );
    let relevel =
        !reopen && rearm_changes_level(select.read(cx).recording_mode, request.recording_mode);
    if reopen {
        close_overlay_windows(cx);
    }

    let display = request
        .display
        .clone()
        .or_else(|| pinned.as_ref().map(|window| window.display_id.clone()));

    select.update(cx, |select, cx| {
        select.arm(Some(request.mode), request.recording_mode, pinned, cx)
    });
    sync_camera_presentation(cx);
    if relevel {
        cx.defer(|cx| lower_target_overlays(false, cx));
    }

    if request.mode == TargetType::Window
        || (request.mode == TargetType::Area && request.recording_mode != Mode::Screenshot)
    {
        arm_camera_park(request.mode, cx);
    }

    let displays = match &display {
        Some(id) => scap_targets::Display::from_id(id)
            .map(|display| vec![display])
            .unwrap_or_default(),
        None => scap_targets::Display::list(),
    };
    let displays = if displays.is_empty() {
        vec![scap_targets::Display::primary()]
    } else {
        displays
    };
    let wanted: Vec<DisplayId> = displays.iter().map(|display| display.id()).collect();

    // Drop overlays for displays this request no longer covers.
    let stale: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .filter(|(id, _)| !wanted.contains(id))
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        close_overlay(&id, cx);
    }

    let focus_display = scap_targets::Display::get_containing_cursor()
        .map(|display| display.id())
        .filter(|id| wanted.contains(id))
        .or_else(|| wanted.first().cloned());

    for display in displays {
        let id = display.id();
        if cx
            .global::<AppWindows>()
            .overlays
            .iter()
            .any(|(existing, _)| existing == &id)
        {
            continue;
        }
        open_overlay(
            &display,
            select.clone(),
            Some(&id) == focus_display.as_ref(),
            cx,
        );
    }

    // `global_shortcut.register("Escape")` while the overlays are up
    // (`target_select_overlay.rs:595-617`): with the main window hidden below
    // and the overlays non-activating, a plain key handler has nothing to be
    // delivered to.
    if cx.global::<AppWindows>().overlays.is_empty() {
        disarm_target_selection(cx);
        return false;
    }
    platform::register_escape_hotkey();
    #[cfg(target_os = "linux")]
    if uses_wayland() {
        watch_wayland_unplugs(cx);
    }
    // Screenshot cards sit above pop-up menus; under a picker they step down
    // so it gets every click.
    crate::screenshot_card::set_picker_open(true, cx);
    true
}

/// Put back every window the picker moved or resized: the picker closed
/// without recording them.
fn restore_arranged_windows(cx: &mut App) {
    let arranged = TargetSelect::global(cx).update(cx, |select, _| select.take_arranged());
    crate::foreign_window::put_back_all(arranged, cx.background_executor());
}

/// A start the user turned back from (a storage or microphone prompt): the
/// windows the picker shaped go back. Never while a capture runs, which may be
/// recording them.
pub(crate) fn restore_arranged_windows_if_idle(cx: &mut App) {
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle && !preparing_recording(cx) {
        restore_arranged_windows(cx);
        if committed_area_overlay(cx).is_some() {
            close_target_overlays(cx);
        }
    }
}

pub(crate) fn dismiss_cancelled_recording_area(cx: &mut App) {
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && committed_area_overlay(cx).is_some()
        && !preparing_recording(cx)
    {
        dismiss_target_overlays(cx);
    }
}

/// A recording or screenshot is about to capture the windows the picker
/// shaped, so they stay where they are.
fn keep_arranged_windows(cx: &mut App) {
    TargetSelect::global(cx).update(cx, |select, _| {
        select.take_arranged();
    });
}

/// Close the overlays and clear the main window's armed target -- Escape, the
/// overlay's own close button, or the main window toggling the mode off.
///
/// A "cancelled" dismissal in the Tauri vocabulary, which is the kind that
/// reveals the main window again (`dismissalReveals`,
/// `new-main/index.tsx:2047-2058`). With `keepMainHiddenOnCancel` it only
/// comes back if it was on screen when the picker opened.
pub fn dismiss_target_overlays(cx: &mut App) {
    dismiss_overlays(true, cx);
}

/// [`dismiss_target_overlays`]; `restore_captures` puts back the cards, the
/// Studio stack and the history band the picker cleared.
fn dismiss_overlays(restore_captures: bool, cx: &mut App) {
    crate::scrolling_capture::disarm_picker();
    crate::screenshot_canvas::combine::cancel_pending_capture(cx);
    crate::screenshot_output::release_shutter();
    restore_arranged_windows(cx);
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && RecordingSession::global(cx)
            .read(cx)
            .editor_recording_target()
            .is_some()
    {
        abort_editor_recording_flow(cx);
        return;
    }
    close_target_overlays(cx);
    picker_screen_ready(cx);
    if restore_captures {
        restore_captures_after_cancel(cx);
    }
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _window, cx| {
        view.cancel_deep_link_start();
        view.clear_target(cx);
    })
    .ok();

    // An editor-owned picker cancelled: clear the editor recording target and
    // reveal that editor with focus, record modal closed -- the non-
    // "editorRecording" branch of the `targetMode == null && hiddenForPicker`
    // effect (`ClipsSidebar.tsx:413-426`). The main window stays wherever it
    // was; the editor owns the foreground again.
    if let Some(editor_path) = cx
        .global_mut::<AppWindows>()
        .editor_hidden_for_picker
        .take()
    {
        RecordingSession::global(cx)
            .update(cx, |session, _| session.set_editor_recording_target(None));
        tracing::info!(path = %editor_path.display(), "editor picker dismissed");
        if let Some(handle) = editor_window_handle(&editor_path, cx) {
            handle
                .update(cx, |view, _window, cx| view.editor_picker_dismissed(cx))
                .ok();
            reveal_editor_window(&editor_path, None, cx);
            return;
        }
        // The editor went away under the picker; reveal the main window so
        // the app is not left with no visible window at all.
        show_main_window(cx);
        return;
    }

    let windows = cx.global_mut::<AppWindows>();
    let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
    let was_visible = std::mem::take(&mut windows.main_visible_before_picker);
    let idle = RecordingSession::global(cx).read(cx).phase == Phase::Idle;
    let keep_hidden = crate::store::GeneralSettings::load().keep_main_hidden_on_cancel;
    let screenshot = TargetSelect::global(cx).read(cx).recording_mode == Mode::Screenshot;
    tracing::info!(hidden, was_visible, idle, keep_hidden, screenshot, "picker dismissed");
    if reveal_main_after_picker_cancel(hidden, was_visible, idle, keep_hidden, screenshot) {
        show_main_window(cx);
    }
}

/// The picker goes as on Esc, but the main window it hid stays hidden for the
/// capture asked for next: a picker that opens keeps the visibility saved
/// when this one opened, rather than the main window showing in between.
///
/// What the picker cleared (the cards, the Studio stack, the history band)
/// stays away too: the next capture puts it back, as after any capture.
///
/// Returns the overlays' window numbers (macOS), ordered out now: the next
/// capture waits for them to leave the screen ([`overlays_gone`]).
pub fn dismiss_target_overlays_for_next_picker(cx: &mut App) -> Vec<u32> {
    #[cfg(target_os = "macos")]
    let leaving: Vec<(u32, platform::NativeWindow)> = {
        let overlays: Vec<_> = cx
            .global::<AppWindows>()
            .overlays
            .iter()
            .map(|(_, handle)| *handle)
            .collect();
        overlays
            .into_iter()
            .filter_map(|handle| {
                handle
                    .update(cx, |_, window, _| {
                        let number = platform::window_number(window)
                            .and_then(|number| u32::try_from(number).ok())?;
                        Some((number, platform::native_window(window)?))
                    })
                    .ok()
                    .flatten()
            })
            .collect()
    };
    let windows = cx.global_mut::<AppWindows>();
    let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
    let was_visible = windows.main_visible_before_picker;
    dismiss_overlays(false, cx);
    cx.default_global::<CapturesHeldForNext>().0 = true;
    let windows = cx.global_mut::<AppWindows>();
    windows.main_hidden_for_picker = hidden;
    windows.main_visible_before_picker = was_visible;
    #[cfg(target_os = "macos")]
    return order_out_leaving(leaving, cx);
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// Orders the dismissed overlays out with no gpui borrow held, rather than
/// whenever their windows finish closing; their window numbers.
#[cfg(target_os = "macos")]
fn order_out_leaving(leaving: Vec<(u32, platform::NativeWindow)>, cx: &mut App) -> Vec<u32> {
    let (numbers, natives): (Vec<u32>, Vec<platform::NativeWindow>) = leaving.into_iter().unzip();
    cx.spawn(async move |_| {
        for native in &natives {
            platform::hide_native(native);
        }
    })
    .detach();
    numbers
}

/// How often a capture asks whether dismissed overlays are still on screen,
/// and how many times before it captures anyway (half a second).
const OVERLAYS_LEAVE_POLL: std::time::Duration = std::time::Duration::from_millis(4);
const OVERLAYS_LEAVE_POLLS: u32 = 125;
/// One display frame, for the screen to be put together without them.
const OVERLAYS_LEAVE_FRAME: std::time::Duration = std::time::Duration::from_millis(17);

/// Resolves once none of the windows numbered in `numbers` is on screen, as
/// the window server lists them, and one display frame more. Every capture
/// started after a cancelled countdown waits on this, a picker's freeze grab
/// and a direct shot alike: a grab before then takes the countdown's dim.
pub async fn overlays_gone(numbers: Vec<u32>, executor: gpui::BackgroundExecutor) {
    let started = std::time::Instant::now();
    let timed_out =
        wait_until_off_screen(&numbers, crate::overlay_backdrop::any_on_screen, &executor).await;
    if timed_out {
        tracing::warn!("dismissed overlays still on screen; capturing anyway");
    }
    if !numbers.is_empty() {
        tracing::info!(
            waited_ms = started.elapsed().as_secs_f64() * 1000.,
            "dismissed overlays off screen"
        );
    }
}

/// [`overlays_gone`] with the window server's answer passed in. True when it
/// gave up waiting.
async fn wait_until_off_screen(
    numbers: &[u32],
    on_screen: impl Fn(&[u32]) -> bool,
    executor: &gpui::BackgroundExecutor,
) -> bool {
    if numbers.is_empty() {
        return false;
    }
    let mut polls = 0;
    let mut timed_out = false;
    while on_screen(numbers) {
        polls += 1;
        if polls >= OVERLAYS_LEAVE_POLLS {
            timed_out = true;
            break;
        }
        executor.timer(OVERLAYS_LEAVE_POLL).await;
    }
    executor.timer(OVERLAYS_LEAVE_FRAME).await;
    timed_out
}

/// Set while a countdown cancelled for another capture has left the cards,
/// the Studio stack and the history band away for it. A picker that opens or
/// a capture that finishes takes over (each puts them back as it ends).
#[derive(Default)]
struct CapturesHeldForNext(bool);

impl Global for CapturesHeldForNext {}

fn captures_held_for_next(cx: &App) -> bool {
    cx.try_global::<CapturesHeldForNext>().is_some_and(|held| held.0)
}

/// A picker opened or a capture finished: it puts the captures back itself.
fn captures_taken_over(cx: &mut App) {
    if captures_held_for_next(cx) {
        cx.global_mut::<CapturesHeldForNext>().0 = false;
    }
}

/// A picker reopened over one that already hid the main window keeps the
/// visibility saved when the first one opened.
fn picker_start_visibility(
    already_hidden_for_picker: bool,
    saved: bool,
    visible_now: bool,
) -> bool {
    if already_hidden_for_picker {
        saved
    } else {
        visible_now
    }
}

/// Linux: whether the main window was on screen as a picker opens, from the
/// visibility the Wayland backend keeps or else the X11 map state. When
/// neither answers it counts as on screen, so a cancel still brings it back.
#[cfg(target_os = "linux")]
fn picker_main_visibility(retained: Option<bool>, mapped: impl FnOnce() -> Option<bool>) -> bool {
    retained.or_else(mapped).unwrap_or(true)
}

/// A screenshot picker puts the main window back as it found it: a closed
/// one stays closed, whatever `keepMainHiddenOnCancel` says.
fn reveal_main_after_picker_cancel(
    hidden_for_picker: bool,
    was_visible: bool,
    idle: bool,
    keep_hidden: bool,
    screenshot: bool,
) -> bool {
    hidden_for_picker && idle && (was_visible || !(keep_hidden || screenshot))
}

/// The level the open picker's overlays take: screenshot pickers shield the
/// screen ([`platform::screenshot_picker_level`]); recording pickers keep
/// theirs, above the menu bar only.
pub(crate) fn picker_level(cx: &App) -> isize {
    if TargetSelect::global(cx).read(cx).recording_mode == Mode::Screenshot {
        platform::screenshot_picker_level()
    } else {
        platform::target_overlay_level()
    }
}

/// Drop the picker overlays under macOS's own prompts while one is asking
/// the user something (they sit one level above the menu bar, over every
/// alert), then put them back.
pub fn lower_target_overlays(lowered: bool, cx: &mut App) {
    let overlays: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| *handle)
        .collect();
    let level = if lowered { 0 } else { picker_level(cx) };
    for handle in overlays {
        let native = handle
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten();
        if let Some(native) = native {
            platform::set_panel_level(&native, level);
        }
    }
}

/// Close the overlays and disarm the cursor probe, leaving the main window's
/// selection alone.
pub fn close_target_overlays(cx: &mut App) {
    if !cx.global::<AppWindows>().overlays.is_empty() {
        CaptureTurn::advance(cx);
    }
    // A text capture the picker was opened for ends with the picker.
    crate::text_capture::cancel_pending();
    close_overlay_windows(cx);
    disarm_target_selection(cx);
    crate::capture_overlay::picker_closed(cx);
}

fn disarm_target_selection(cx: &mut App) {
    let select = TargetSelect::global(cx);
    select.update(cx, |select, cx| {
        let recording_mode = select.recording_mode;
        select.arm(None, recording_mode, None, cx);
    });
    sync_camera_presentation(cx);
    settle_camera_level(cx);
}

fn area_overlay_matches(
    target: &ScreenCaptureTarget,
    candidate: &ScreenCaptureTarget,
    capture_excluded: bool,
) -> bool {
    let (
        ScreenCaptureTarget::Area { screen, bounds },
        ScreenCaptureTarget::Area {
            screen: candidate_screen,
            bounds: candidate_bounds,
        },
    ) = (target, candidate)
    else {
        return false;
    };
    capture_excluded
        && screen == candidate_screen
        && bounds.position() == candidate_bounds.position()
        && bounds.size() == candidate_bounds.size()
}

/// The picker overlay an area recording keeps on screen as its outline, when
/// it can be kept out of the recording: macOS leaves it out by window number,
/// Windows by display affinity, set here. Linux has neither and closes it.
fn area_overlay_for_recording(
    target: &ScreenCaptureTarget,
    cx: &mut App,
) -> Option<WindowHandle<OverlayWindow>> {
    let ScreenCaptureTarget::Area { screen, .. } = target else {
        return None;
    };
    let handle = overlay_handle(Some(screen.clone()), cx)?;
    let (candidate, capture_excluded) = handle
        .update(cx, |view, window, cx| {
            let candidate = view.target(cx)?;
            #[cfg(target_os = "macos")]
            let capture_excluded = platform::window_is_visible(window)
                && platform::window_number(window).is_some_and(|number| number > 0);
            #[cfg(windows)]
            let capture_excluded = platform::window_is_visible(window)
                .then(|| platform::native_window(window))
                .flatten();
            #[cfg(not(any(target_os = "macos", windows)))]
            let capture_excluded = {
                let _ = window;
                false
            };
            Some((candidate, capture_excluded))
        })
        .ok()
        .flatten()?;
    // Outside the update: the affinity change reaches the window server
    // without a gpui borrow held. A remote or streamed session keeps windows
    // in captures, and then the outline would be in the recording.
    #[cfg(windows)]
    let capture_excluded = capture_excluded.is_some_and(|native| {
        platform::set_window_capture_hidden(&native, true);
        platform::window_capture_hidden(&native)
    });
    area_overlay_matches(target, &candidate, capture_excluded).then_some(handle)
}

fn close_other_overlays(retained: WindowHandle<OverlayWindow>, cx: &mut App) {
    let closing: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .filter(|(_, handle)| *handle != retained)
        .map(|(display, _)| display.clone())
        .collect();
    for display in closing {
        close_overlay(&display, cx);
    }
}

fn retain_recording_area(
    target: &ScreenCaptureTarget,
    cx: &mut App,
) -> Option<WindowHandle<OverlayWindow>> {
    let Some(handle) = area_overlay_for_recording(target, cx) else {
        close_target_overlays(cx);
        return None;
    };
    let committed = handle
        .update(cx, |view, _, cx| {
            view.is_recording_area() || view.commit_area_for_recording(cx)
        })
        .unwrap_or(false);
    if !committed {
        close_target_overlays(cx);
        return None;
    }
    release_camera_park(cx);
    close_other_overlays(handle, cx);
    platform::unregister_escape_hotkey();
    disarm_target_selection(cx);
    Some(handle)
}

fn committed_area_overlay(cx: &App) -> Option<WindowHandle<OverlayWindow>> {
    let [(_, handle)] = cx.global::<AppWindows>().overlays.as_slice() else {
        return None;
    };
    handle.read(cx).ok()?.is_recording_area().then_some(*handle)
}

pub(crate) fn preparing_recording(cx: &App) -> bool {
    cx.global::<AppWindows>()
        .main
        .read(cx)
        .is_ok_and(MainWindow::is_preparing_recording)
}

fn recording_outline_level(phase: Phase, preparing: impl FnOnce() -> bool) -> Option<isize> {
    if phase == Phase::Idle {
        return preparing().then_some(0);
    }
    Some(platform::recording_area_level())
}

fn make_recording_area_passive(handle: WindowHandle<OverlayWindow>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let outline = cx.update(|cx| {
            let phase = RecordingSession::global(cx).read(cx).phase;
            let level = recording_outline_level(phase, || preparing_recording(cx))?;
            if committed_area_overlay(cx) != Some(handle) {
                return None;
            }
            let native = handle
                .update(cx, |_, window, _| platform::native_window(window))
                .ok()
                .flatten();
            Some((native, level))
        });
        let Some((native, level)) = outline else {
            return;
        };
        let passive = native.is_some_and(|native| {
            let passive = platform::set_window_click_through(&native, true);
            if passive {
                platform::set_panel_level(&native, level);
            }
            passive
        });
        if !passive {
            tracing::warn!("recording area click-through failed; removing the outline");
            cx.update(|cx| {
                let display = cx
                    .global::<AppWindows>()
                    .overlays
                    .iter()
                    .find(|(_, current)| *current == handle)
                    .map(|(display, _)| display.clone());
                if let Some(display) = display {
                    close_overlay(&display, cx);
                }
            });
        }
    })
    .detach();
}

/// Repaint every overlay. The cursor probe runs while none of them is the
/// active window, and an inactive window only repaints when told to.
pub fn refresh_target_overlays(cx: &mut App) {
    let handles: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| *handle)
        .collect();
    for handle in handles {
        handle
            .update(cx, |_, window, cx| {
                cx.notify();
                window.refresh();
            })
            .ok();
    }
}

/// [`refresh_target_overlays`] for a mic level change: only the overlays whose
/// meter would visibly move repaint.
pub fn refresh_microphone_overlays(cx: &mut App) {
    let handles: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| *handle)
        .collect();
    for handle in handles {
        handle
            .update(cx, |view, window, cx| {
                if view.microphone_level_moved(window, cx) {
                    cx.notify();
                    window.refresh();
                }
            })
            .ok();
    }
}

/// The overlays' native window numbers, for capture exclusion.
fn overlay_handles(cx: &App) -> Vec<gpui::AnyWindowHandle> {
    cx.global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| (*handle).into())
        .collect()
}

fn overlay_window_numbers(cx: &mut App) -> impl Iterator<Item = isize> + '_ {
    let handles: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| *handle)
        .collect();
    handles.into_iter().filter_map(move |handle| {
        handle
            .update(cx, |_, window, _| platform::window_number(window))
            .ok()
            .flatten()
    })
}

fn overlay_window_ids(cx: &mut App) -> Vec<scap_targets::WindowId> {
    overlay_window_numbers(cx)
        .filter_map(|number| number.to_string().parse().ok())
        .collect()
}

#[cfg(target_os = "macos")]
pub(crate) fn picker_window_numbers(cx: &mut App) -> Vec<u32> {
    let count = cx.global::<AppWindows>().overlays.len();
    let numbers: Vec<_> = overlay_window_numbers(cx)
        .filter_map(|number| u32::try_from(number).ok().filter(|id| *id != 0))
        .collect();
    if numbers.len() == count {
        numbers
    } else {
        Vec::new()
    }
}

/// The overlay's "Sign In To Use": close the picker and put the sign-in
/// prompt on the main window, brought forward even when the picker was opened
/// from the tray with the main window closed.
pub fn show_instant_sign_in(kind: crate::main_window::TargetType, cx: &mut App) {
    dismiss_target_overlays(cx);
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _, cx| view.show_sign_in_prompt(kind, cx))
        .ok();
    show_main_window(cx);
}

/// How long Start waits for the picker's window moves to land. A move waits
/// on the target app; one still pending after this does not start a
/// recording of bounds that are about to change.
const ARRANGE_SETTLE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

pub fn start_recording_from_overlay(target: ScreenCaptureTarget, cx: &mut App) {
    if !TargetSelect::global(cx).read(cx).has_arranged() {
        start_recording_from_overlay_now(target, cx);
        return;
    }
    // A size the user just chose may still be on its way to the window, and
    // the capture reads the window's bounds when it starts. The Start belongs
    // to these overlays: dismissing them, or opening a new picker, drops it.
    let overlays = overlay_handles(cx);
    let settled = crate::foreign_window::in_order(|| ());
    cx.spawn(async move |cx| {
        let limit = cx.background_executor().timer(ARRANGE_SETTLE_LIMIT);
        let settled = matches!(
            futures_util::future::select(std::pin::pin!(settled), std::pin::pin!(limit)).await,
            futures_util::future::Either::Left(_)
        );
        cx.update(|cx| {
            let current = overlay_handles(cx);
            if current.is_empty() || current != overlays {
                return;
            }
            if !settled {
                tracing::warn!("a picked window is still moving; recording not started");
                // The picker has nowhere to show the error: close it, which
                // puts the windows back, and bring the main window forward.
                dismiss_target_overlays(cx);
                show_main_window(cx);
                RecordingSession::global(cx).update(cx, |session, cx| {
                    session.error =
                        Some("The window is still being resized. Try starting again.".into());
                    cx.notify();
                });
                return;
            }
            start_recording_from_overlay_now(target, cx);
        });
    })
    .detach();
}

fn start_recording_from_overlay_now(target: ScreenCaptureTarget, cx: &mut App) {
    let main = cx.global::<AppWindows>().main;
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle
        || main
            .update(cx, |view, _, _| view.is_preparing_recording())
            .unwrap_or(true)
    {
        return;
    }
    take_picker_cleared_history(cx);
    // Collected before the windows go away: the capture starts a beat after
    // this, and an overlay that has not finished closing must not end up in
    // the recording.
    let excluded = overlay_window_ids(cx);
    let area = matches!(&target, ScreenCaptureTarget::Area { .. });
    let retained = if area && cfg!(any(target_os = "macos", windows)) {
        area_overlay_for_recording(&target, cx).filter(|handle| {
            handle
                .update(cx, |view, _, cx| view.commit_area_for_recording(cx))
                .unwrap_or(false)
        })
    } else {
        None
    };
    let retained_area = retained.is_some();
    match retained {
        Some(handle) => close_other_overlays(handle, cx),
        // A remote or streamed Windows session cannot leave the outline out
        // of the capture, so it records the area without one.
        None if area && cfg!(target_os = "macos") => {
            dismiss_target_overlays(cx);
            RecordingSession::global(cx).update(cx, |session, cx| {
                session.error = Some(tr::dialog::capture::area_unavailable().into());
                cx.notify();
            });
            return;
        }
        None => {
            release_camera_park(cx);
            close_target_overlays(cx);
        }
    }

    let preparing = main
        .update(cx, |view, window, cx| {
            view.start_recording_with_target(target, excluded, window, cx);
            view.is_preparing_recording()
        })
        .unwrap_or(false);
    if !preparing && RecordingSession::global(cx).read(cx).phase == Phase::Idle {
        dismiss_target_overlays(cx);
    } else if !retained_area {
        cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
        cx.global_mut::<AppWindows>().editor_hidden_for_picker = None;
    }
}

/// Escape mid-drag puts the area back rather than closing the picker. True
/// when an overlay had a drag to cancel.
fn cancel_area_drags(cx: &mut App) -> bool {
    let overlays = cx.global::<AppWindows>().overlays.clone();
    let mut cancelled = false;
    for (_, overlay) in overlays {
        cancelled |= overlay
            .update(cx, |view, _, cx| view.cancel_area_drag(cx))
            .unwrap_or(false);
    }
    cancelled
}

pub fn release_other_area_locks(display: &DisplayId, cx: &mut App) {
    let overlays = cx.global::<AppWindows>().overlays.clone();
    for (id, overlay) in overlays {
        if &id != display {
            overlay
                .update(cx, |view, _, cx| view.release_area_lock(cx))
                .ok();
        }
    }
}

/// Seed an area selection on the overlay for a display (harness path -- the
/// real one is a mouse drag, and unprivileged synthetic drags are dropped).
pub fn seed_area_selection(display: Option<DisplayId>, crop: AreaRect, cx: &mut App) -> bool {
    let Some(handle) = overlay_handle(display, cx) else {
        return false;
    };
    handle
        .update(cx, |view, _window, cx| view.set_crop(crop, cx))
        .is_ok()
}

pub fn has_overlay(display: Option<DisplayId>, cx: &App) -> bool {
    overlay_handle(display, cx).is_some()
}

/// Drive an overlay's Start button (harness path).
pub fn start_from_overlay(display: Option<DisplayId>, cx: &mut App) -> bool {
    let Some(handle) = overlay_handle(display, cx) else {
        return false;
    };
    handle
        .update(cx, |view, window, cx| view.start_recording(window, cx))
        .is_ok()
}

fn overlay_handle(display: Option<DisplayId>, cx: &App) -> Option<WindowHandle<OverlayWindow>> {
    let overlays = &cx.global::<AppWindows>().overlays;
    match display {
        Some(id) => overlays
            .iter()
            .find(|(existing, _)| existing == &id)
            .map(|(_, handle)| *handle),
        None => overlays.first().map(|(_, handle)| *handle),
    }
}

fn target_overlay_window_bounds(
    bounds: scap_targets::bounds::LogicalBounds,
    capture_scale: f32,
) -> Bounds<Pixels> {
    #[cfg(target_os = "windows")]
    let origin = point(
        px(bounds.position().x() as f32),
        px(bounds.position().y() as f32),
    );
    #[cfg(target_os = "linux")]
    let origin = point(
        px(bounds.position().x() as f32 / capture_scale),
        px(bounds.position().y() as f32 / capture_scale),
    );
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let origin = point(px(0.), px(0.));
    Bounds {
        origin,
        size: size(
            px(bounds.size().width() as f32 / capture_scale),
            px(bounds.size().height() as f32 / capture_scale),
        ),
    }
}

fn open_overlay(
    display: &scap_targets::Display,
    select: Entity<TargetSelect>,
    focus: bool,
    cx: &mut App,
) {
    let Some(bounds) = display.raw_handle().logical_bounds() else {
        tracing::error!("display has no logical bounds; overlay not opened");
        return;
    };
    let width = bounds.size().width();
    let height = bounds.size().height();
    let main = cx.global::<AppWindows>().main;
    let capture_scale = main
        .update(cx, |_, window, _| {
            crate::target_overlay::capture_scale_factor(window)
        })
        .unwrap_or(1.);
    let window_bounds = WindowBounds::Windowed(target_overlay_window_bounds(bounds, capture_scale));
    #[cfg(target_os = "linux")]
    let overlay_display = if uses_wayland() {
        let Some(matched) = platform_display_for_capture(display, cx) else {
            let capture_display_id = display.id();
            tracing::warn!(%capture_display_id, "could not match capture display to a Wayland output");
            crate::text_capture::show_capture_failed(true, cx);
            return;
        };
        let capture_display_id = display.id();
        let uuid = display.raw_handle().wayland_uuid();
        tracing::info!(
            %capture_display_id,
            ?uuid,
            output = ?matched.id(),
            output_uuid = ?matched.uuid().ok(),
            "picker overlay opens on its Wayland output"
        );
        Some(matched)
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let window_bounds = if overlay_display.is_some() {
        WindowBounds::Fullscreen(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(width as f32), px(height as f32)),
        })
    } else {
        window_bounds
    };

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            // macOS corrects the origin after opening; X11 needs the display's
            // origin here because its native panel placement is a no-op.
            window_bounds: Some(window_bounds),
            #[cfg(target_os = "linux")]
            display_id: overlay_display.as_ref().map(|display| display.id()),
            #[cfg(target_os = "windows")]
            display_id: gpui_display_id(Some(display), cx),
            titlebar: None,
            // `NSWindowStyleMaskNonActivatingPanel` in windows.rs: the overlay
            // takes clicks without activating the app over the one being
            // recorded.
            kind: WindowKind::PopUp,
            focus: false,
            // Shown once it has been moved onto its display, so it never
            // paints a frame in the wrong place.
            show: false,
            is_resizable: false,
            is_minimizable: false,
            // Above the menu bar the overlay's top strip is reachable, and
            // AppKit would treat a drag there as a titlebar drag and move the
            // whole overlay instead of drawing the selection.
            #[cfg(target_os = "macos")]
            app_owns_titlebar_drag: true,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        {
            let display = *display;
            move |window, cx| cx.new(|cx| OverlayWindow::new(&display, select, window, cx))
        },
    );

    match handle {
        Ok(handle) => {
            cx.global_mut::<AppWindows>()
                .overlays
                .push((display.id(), handle));
            #[cfg(target_os = "linux")]
            if uses_wayland() {
                remember_overlay_output(display.id(), display.raw_handle().wayland_uuid(), cx);
            }
            if handle
                .read(cx)
                .is_ok_and(|overlay| overlay.recording_mode(cx) == Mode::Screenshot)
            {
                keep_out_of_recording(handle, cx);
            }
            // Only *read* the native handle while the App is borrowed; the
            // AppKit calls that move, raise and show the panel synchronously
            // re-enter gpui's own window callbacks, so they run from a fresh
            // runloop turn where nothing is borrowed (see
            // `platform::place_overlay_panel`).
            let native = handle
                .update(cx, |_, window, _| platform::native_window(window))
                .ok()
                .flatten();
            let (x, y) = (bounds.position().x(), bounds.position().y());
            let level = picker_level(cx);
            cx.spawn(async move |cx| {
                if !cx.update(|cx| {
                    cx.global::<AppWindows>()
                        .overlays
                        .iter()
                        .any(|(_, current)| *current == handle)
                }) {
                    return;
                }
                if let Some(native) = &native {
                    let place = || {
                        platform::place_overlay_panel(native, x, y, width, height, level)
                    };
                    #[cfg(target_os = "macos")]
                    if crate::scrolling_capture::picker_armed() {
                        platform::fade_in_native(
                            native,
                            crate::scrolling_capture::OVERLAY_FADE,
                            crate::scrolling_capture::OVERLAY_EASE,
                            place,
                        );
                    } else {
                        place();
                    }
                    #[cfg(not(target_os = "macos"))]
                    place();
                }
                handle
                    .update(cx, |view, window, cx| {
                        // Restart the macOS 26 display link now that the
                        // window is visible (the unit-3 finding).
                        platform::kick_display_link(window);
                        crate::scrolling_capture::picker_placed();
                        if focus {
                            // Escape is a key handler on the overlay here
                            // rather than the Tauri app's global shortcut, so
                            // one overlay has to hold focus for it to arrive.
                            let focus_handle = view.focus_handle();
                            window.focus(&focus_handle, cx);
                            #[cfg(any(target_os = "linux", target_os = "windows"))]
                            window.activate_window();
                        }
                        window.refresh();
                    })
                    .ok();
                // GNOME at times puts a new fullscreen window on the output
                // already in use: once the overlay knows which output it is
                // on, one on the wrong one moves to its own.
                #[cfg(target_os = "linux")]
                if uses_wayland() {
                    for wait in [150, 350] {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(wait))
                            .await;
                        let moved = handle
                            .update(cx, |_, window, _| window.fullscreen_on_preferred_output())
                            .unwrap_or(false);
                        if moved {
                            tracing::info!("picker overlay moved to its own output");
                        }
                    }
                }
                raise_camera_above_overlays(cx);
            })
            .detach();
        }
        Err(error) => tracing::error!("target select overlay failed to open: {error:#}"),
    }
}

fn close_overlay(id: &DisplayId, cx: &mut App) {
    let overlays = &mut cx.global_mut::<AppWindows>().overlays;
    let Some(index) = overlays.iter().position(|(existing, _)| existing == id) else {
        return;
    };
    let (_, handle) = overlays.remove(index);
    let none_left = overlays.is_empty();
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
    if none_left {
        crate::screenshot_card::set_picker_open(false, cx);
    }
}

/// An overlay moved or changed screens, as AppKit and Windows move a
/// window off a display that was unplugged: the picker drops the overlays of
/// displays that are gone and keeps working on the rest. A countdown whose
/// display is gone, or a picker with no display left, is cancelled.
pub fn close_unplugged_overlays(cx: &mut App) {
    // Wayland: `watch_wayland_unplugs` reads the outputs off the UI thread
    // and closes the picker itself.
    #[cfg(target_os = "linux")]
    if uses_wayland() {
        return;
    }
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        return;
    }
    let open: Vec<DisplayId> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    if open.is_empty() {
        return;
    }
    let connected: Vec<DisplayId> = scap_targets::Display::list()
        .iter()
        .map(|display| display.id())
        .collect();
    let unplugged = crate::capture_overlay::unplugged_displays(&open, &connected);
    if unplugged.is_empty() {
        return;
    }
    tracing::info!(?unplugged, "picker display unplugged");
    if crate::capture_overlay::countdown_screen(cx)
        .is_some_and(|screen| unplugged.contains(&screen))
    {
        crate::capture_overlay::cancel_countdown_for_unplugged_display(cx);
        return;
    }
    for id in &unplugged {
        close_overlay(id, cx);
        crate::capture_overlay::display_unplugged(id, cx);
    }
    let remaining: Vec<_> = cx.global::<AppWindows>().overlays.clone();
    if remaining.is_empty() {
        let screenshot = TargetSelect::global(cx).read(cx).recording_mode == Mode::Screenshot;
        dismiss_target_overlays(cx);
        if screenshot {
            crate::text_capture::show_display_disconnected(cx);
        }
        return;
    }
    let under_pointer = scap_targets::Display::get_containing_cursor().map(|display| display.id());
    let focused = remaining
        .iter()
        .find(|(id, _)| Some(id) == under_pointer.as_ref())
        .unwrap_or(&remaining[0])
        .1;
    focused
        .update(cx, |view, window, cx| {
            let focus_handle = view.focus_handle();
            window.focus(&focus_handle, cx);
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            window.activate_window();
            window.refresh();
        })
        .ok();
}

/// Wayland: the output each open picker overlay was made for, by name.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct WaylandOverlayOutputs(Vec<(DisplayId, String)>);

#[cfg(target_os = "linux")]
impl Global for WaylandOverlayOutputs {}

#[cfg(target_os = "linux")]
fn remember_overlay_output(id: DisplayId, uuid: Option<impl std::fmt::Display>, cx: &mut App) {
    let outputs = &mut cx.default_global::<WaylandOverlayOutputs>().0;
    outputs.retain(|(existing, _)| existing != &id);
    if let Some(uuid) = uuid {
        outputs.push((id, uuid.to_string()));
    }
}

#[cfg(target_os = "linux")]
fn remembered_overlay_outputs(cx: &App) -> Vec<(DisplayId, String)> {
    cx.try_global::<WaylandOverlayOutputs>()
        .map(|outputs| outputs.0.clone())
        .unwrap_or_default()
}

/// The names of the Wayland outputs connected now.
#[cfg(target_os = "linux")]
fn wayland_output_names() -> Vec<String> {
    scap_targets::Display::list()
        .iter()
        .filter_map(|display| display.raw_handle().wayland_uuid())
        .map(|uuid| uuid.to_string())
        .collect()
}

/// The open overlays whose output is no longer in `live`. An empty `live`
/// is a read that failed, never every display unplugged at once.
#[cfg(target_os = "linux")]
fn wayland_gone_overlays(
    open: &[DisplayId],
    remembered: &[(DisplayId, String)],
    live: &[String],
) -> Vec<DisplayId> {
    if live.is_empty() {
        return Vec::new();
    }
    open.iter()
        .filter(|id| {
            remembered
                .iter()
                .any(|(overlay, name)| overlay == *id && !live.contains(name))
        })
        .cloned()
        .collect()
}

/// Wayland: one of the picker's outputs is gone. The overlays left keep
/// display ids that are places in the old output list, so a pick on one of
/// them could capture another display: the whole picker closes, as it does
/// when its last display goes, and opens again on the displays left.
#[cfg(target_os = "linux")]
fn close_picker_for_gone_output(cx: &mut App) {
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle
        || cx.global::<AppWindows>().overlays.is_empty()
    {
        return;
    }
    let screenshot = TargetSelect::global(cx).read(cx).recording_mode == Mode::Screenshot
        || crate::capture_overlay::countdown_screen(cx).is_some();
    tracing::info!("a picker display was unplugged; the picker closes");
    dismiss_target_overlays(cx);
    if screenshot {
        crate::text_capture::show_display_disconnected(cx);
    }
}

/// How often an open Wayland picker reads the outputs again.
#[cfg(target_os = "linux")]
const WAYLAND_UNPLUG_CHECK: std::time::Duration = std::time::Duration::from_secs(1);

/// Wayland tells an app nothing when an output goes, and the compositor moves
/// that output's overlay onto another one. While picker overlays are open
/// the outputs are read once a second, off the UI thread, and a gone output
/// closes the picker. The watch ends at the first check that finds no
/// overlay open.
#[cfg(target_os = "linux")]
fn watch_wayland_unplugs(cx: &mut App) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WATCHING: AtomicBool = AtomicBool::new(false);
    if WATCHING.swap(true, Ordering::Relaxed) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WAYLAND_UNPLUG_CHECK).await;
            let open: Vec<DisplayId> = cx.update(|cx| {
                cx.global::<AppWindows>()
                    .overlays
                    .iter()
                    .map(|(id, _)| id.clone())
                    .collect()
            });
            if open.is_empty() {
                break;
            }
            let live = cx
                .background_executor()
                .spawn(async { wayland_output_names() })
                .await;
            cx.update(|cx| {
                let gone = wayland_gone_overlays(&open, &remembered_overlay_outputs(cx), &live);
                if !gone.is_empty() {
                    tracing::info!(?gone, "picker overlays' Wayland outputs are gone");
                    close_picker_for_gone_output(cx);
                }
            });
        }
        // No await between the empty check and here, so a picker opened
        // meanwhile finds the flag already down and starts its own watch.
        WATCHING.store(false, Ordering::Relaxed);
    })
    .detach();
}

fn close_overlay_windows(cx: &mut App) {
    // The Tauri unregister lives next to the close for the same reason: a
    // global Escape may only be swallowed while a picker is actually up.
    platform::unregister_escape_hotkey();
    // The window-variant overlay's `onCleanup`: the camera bubble goes back
    // where the picker found it, unless the pick was committed first.
    revert_camera_park(cx);
    let overlays = std::mem::take(&mut cx.global_mut::<AppWindows>().overlays);
    #[cfg(target_os = "linux")]
    close_overlays_in_order(&overlays, |(_, handle), step| {
        handle
            .update(cx, |_, window, _| match step {
                OverlayClose::Unmap => {
                    window.unmap_now();
                }
                OverlayClose::Remove => window.remove_window(),
            })
            .ok();
    });
    #[cfg(not(target_os = "linux"))]
    for (_, handle) in overlays {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    crate::screenshot_card::set_picker_open(false, cx);
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayClose {
    Unmap,
    Remove,
}

/// Every overlay leaves the screen before any of them is closed. Closing one
/// tears down its renderer first, so closed one by one the overlays of a
/// two-display picker leave the compositor a tenth of a second apart. Each
/// one going takes a fullscreen window off a workspace, and a panel that
/// reloads the window list at that moment can keep the other overlay as a
/// fullscreen window that never closes, and stop taking clicks (GitHub #4119,
/// Hyprland with a Quickshell bar). Unmapped together, they go in one batch.
#[cfg(target_os = "linux")]
fn close_overlays_in_order<T>(overlays: &[T], mut step: impl FnMut(&T, OverlayClose)) {
    for overlay in overlays {
        step(overlay, OverlayClose::Unmap);
    }
    for overlay in overlays {
        step(overlay, OverlayClose::Remove);
    }
}

// -- Our own windows, for capture exclusion and content protection ----------
//
// Window recording on macOS is *display* capture cropped to the target
// window's bounds, with `excluded_windows` removed from the `SCContentFilter`:
// anything overlapping the recorded window is in the frame unless it is
// excluded by id or content-protected. The Tauri app keeps Cap's own windows
// out with two mechanisms, ported below -- ids into the filter
// (`window_exclusion::append_matching_webview_window_ids`) and
// `NSWindowSharingType.None` on the windows themselves
// (`windows::apply_content_protection`).

/// `CapWindowId::title()` (`src-tauri/src/windows.rs:1030-1046`) for the
/// windows this app owns.
///
/// The exclusion rules the user edits in Settings match on *window titles*, and
/// gpui windows are created with `titlebar: None` and never get an `NSWindow`
/// title at all -- so a `CGWindowList` walk (`resolve_excluded_window_ids`)
/// cannot see one of our windows by name, and the rules could never match them.
/// The Tauri app has the same gap and closes it the same way: it never asks the
/// window list about its own windows, it asks `CapWindowId::title()` and takes
/// the `NSWindow.windowNumber()` directly (`window_exclusion.rs:120-193`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnWindow {
    Main,
    Settings,
    Controls,
    Camera,
    ModeSelect,
    Teleprompter,
    TargetSelect,
    Editor,
    ScreenshotEditor,
    Onboarding,
    Notes,
    MeetingSetup,
    MeetingPrompt,
    MeetingIndicator,
}

impl OwnWindow {
    /// Every kind [`own_windows`] can produce. `CapWindowId`'s other variants
    /// (`WindowCaptureOccluder`, `CaptureArea`, `RecordingsOverlay`, `Upgrade`,
    /// `Debug`) have no counterpart in this app; their default rules are still
    /// honoured for *other* processes by `resolve_excluded_window_ids`.
    pub const ALL: [Self; 14] = [
        Self::Main,
        Self::Settings,
        Self::Controls,
        Self::Camera,
        Self::ModeSelect,
        Self::Teleprompter,
        Self::TargetSelect,
        Self::Editor,
        Self::ScreenshotEditor,
        Self::Onboarding,
        Self::Notes,
        Self::MeetingSetup,
        Self::MeetingPrompt,
        Self::MeetingIndicator,
    ];

    /// Chrome that floats over whatever is being recorded and is never part of
    /// the picture, whatever the saved rule list says.
    const ALWAYS_EXCLUDED: [Self; 3] = [
        Self::Teleprompter,
        Self::MeetingPrompt,
        Self::MeetingIndicator,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Main => "Cap",
            Self::Settings => "Cap Settings",
            Self::Controls => "Cap Recording Controls",
            Self::Camera => "Cap Camera",
            Self::ModeSelect => "Cap Mode Selection",
            Self::Teleprompter => "Cap Teleprompter",
            Self::TargetSelect => "Cap Target Select",
            Self::Editor => "Cap Editor",
            Self::ScreenshotEditor => "Cap Screenshot Editor",
            Self::Onboarding => "Welcome to Cap",
            Self::Notes => crate::meetings_ui::documents::TITLE,
            Self::MeetingSetup => crate::meetings_ui::setup::TITLE,
            Self::MeetingPrompt => crate::meetings_ui::live::prompt::TITLE,
            Self::MeetingIndicator => crate::meetings_ui::live::indicator::TITLE,
        }
    }
}

/// The rule list a recording matches our own windows against
/// (`src-tauri/src/recording.rs:1879-1904`): the configured -- or default --
/// exclusions, minus the camera rule in Instant mode (`filter_for_instant_mode`,
/// `window_exclusion.rs:104-111`: instant has no compositing step, so the
/// bubble belongs in the picture), plus a teleprompter rule that is always
/// present whatever the settings say.
fn own_window_exclusion_rules(
    configured: Vec<crate::store::WindowExclusion>,
    mode: RecordingMode,
) -> Vec<crate::store::WindowExclusion> {
    let mut rules = configured;
    if mode == RecordingMode::Instant {
        rules.retain(|rule| rule.window_title.as_deref() != Some(OwnWindow::Camera.title()));
    }
    for kind in OwnWindow::ALWAYS_EXCLUDED {
        let rule = crate::store::WindowExclusion {
            bundle_identifier: None,
            owner_name: None,
            window_title: Some(kind.title().to_string()),
        };
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    rules
}

/// `matches_window_title` (`window_exclusion.rs:175-181`): `WindowExclusion::
/// matches` with only a title to offer, so a bundle-id rule or an owner-name
/// rule cannot match one of our windows -- exactly the Tauri behaviour, since
/// it feeds the same `None, None, Some(title)`.
fn matches_own_title(rules: &[crate::store::WindowExclusion], title: &str) -> bool {
    rules
        .iter()
        .any(|rule| rule.matches(None, None, Some(title)))
}

/// Which of our own windows a rule list covers.
fn excluded_own_windows(rules: &[crate::store::WindowExclusion]) -> Vec<OwnWindow> {
    OwnWindow::ALL
        .into_iter()
        .filter(|kind| matches_own_title(rules, kind.title()))
        .collect()
}

fn content_protection_targets(rules: &[crate::store::WindowExclusion]) -> Vec<OwnWindow> {
    excluded_own_windows(rules)
        .into_iter()
        .filter(|kind| *kind != OwnWindow::Camera)
        // SCK excludes the controls by window ID. NSWindowSharingNone also hides
        // them from Screen Sharing, leaving remote users without recording controls.
        .filter(|kind| !cfg!(target_os = "macos") || *kind != OwnWindow::Controls)
        .collect()
}

/// `window.set_content_protected(matches!(inputs.mode, RecordingMode::Studio))`
/// on the camera window at `recording.rs:1617-1624` -- the one window whose
/// protection is decided by the mode and not by the rules.
fn camera_content_protected(mode: RecordingMode) -> bool {
    mode == RecordingMode::Studio
}

/// One of our windows, with everything the two mechanisms need: the canonical
/// title's kind, the `CGWindowID` to exclude, whether it is on screen, and a
/// retained `NSWindow` for the sharing-type flip.
struct OwnWindowHandle {
    kind: OwnWindow,
    number: Option<isize>,
    visible: bool,
    native: Option<platform::NativeWindow>,
}

fn probe_meeting_window(
    kind: OwnWindow,
    handle: gpui::AnyWindowHandle,
    cx: &mut App,
) -> Option<OwnWindowHandle> {
    handle
        .update(cx, |_, window, _| OwnWindowHandle {
            kind,
            number: platform::window_number(window),
            visible: platform::window_is_visible(window),
            native: platform::native_window(window),
        })
        .ok()
}

fn probe_own_window<V: 'static + gpui::Render>(
    kind: OwnWindow,
    handle: WindowHandle<V>,
    cx: &mut App,
) -> Option<OwnWindowHandle> {
    handle
        .update(cx, |_, window, _| OwnWindowHandle {
            kind,
            number: platform::window_number(window),
            visible: platform::window_is_visible(window),
            native: platform::native_window(window),
        })
        .ok()
}

/// Every window this app owns -- `app.webview_windows()` in both Tauri
/// mechanisms.
///
/// The destructure is deliberate: a new `AppWindows` field stops compiling here
/// until it is either walked or explicitly skipped, which is what keeps the
/// canonical-title table exhaustive as windows are added.
fn own_windows(cx: &mut App) -> Vec<OwnWindowHandle> {
    let AppWindows {
        main,
        controls,
        camera,
        settings,
        onboarding,
        mode_select,
        teleprompter,
        overlays,
        editors,
        deleting_editors: _,
        preparing_cleanup: _,
        screenshot_editors,
        main_hidden_for_picker: _,
        main_visible_before_picker: _,
        main_hidden_by_app: _,
        main_closed_by_user: _,
        main_showing_before_settings: _,
        editor_hidden_for_picker: _,
        camera_park: _,
        camera_preview_hidden: _,
        #[cfg(target_os = "linux")]
            clean_capture: _,
        #[cfg(target_os = "linux")]
            clean_capture_generation: _,
        #[cfg(target_os = "linux")]
            main_closed_during_count: _,
        #[cfg(target_os = "linux")]
            visible_capture: _,
        #[cfg(target_os = "linux")]
            hide_next_capture: _,
        #[cfg(target_os = "linux")]
            deferred_editors: _,
    } = cx.global::<AppWindows>();
    let main = *main;
    let controls = *controls;
    let camera = *camera;
    let settings = *settings;
    let onboarding = *onboarding;
    let mode_select = *mode_select;
    let teleprompter = *teleprompter;
    let overlays: Vec<_> = overlays.iter().map(|(_, handle)| *handle).collect();
    let editors: Vec<_> = editors.iter().map(|(_, handle)| *handle).collect();
    let screenshot_editors: Vec<_> = screenshot_editors
        .iter()
        .map(|(_, handle)| *handle)
        .collect();

    let mut windows = Vec::new();
    windows.extend(probe_own_window(OwnWindow::Main, main, cx));
    windows.extend(controls.and_then(|handle| probe_own_window(OwnWindow::Controls, handle, cx)));
    windows.extend(camera.and_then(|handle| probe_own_window(OwnWindow::Camera, handle, cx)));
    windows.extend(settings.and_then(|handle| probe_own_window(OwnWindow::Settings, handle, cx)));
    windows
        .extend(onboarding.and_then(|handle| probe_own_window(OwnWindow::Onboarding, handle, cx)));
    windows
        .extend(mode_select.and_then(|handle| probe_own_window(OwnWindow::ModeSelect, handle, cx)));
    windows.extend(
        teleprompter.and_then(|handle| probe_own_window(OwnWindow::Teleprompter, handle, cx)),
    );
    for handle in overlays {
        windows.extend(probe_own_window(OwnWindow::TargetSelect, handle, cx));
    }
    for handle in editors {
        windows.extend(probe_own_window(OwnWindow::Editor, handle, cx));
    }
    for handle in screenshot_editors {
        windows.extend(probe_own_window(OwnWindow::ScreenshotEditor, handle, cx));
    }
    let meeting: Vec<(OwnWindow, gpui::AnyWindowHandle)> = cx
        .try_global::<crate::meetings_ui::MeetingWindows>()
        .map(|meeting| {
            let one = |kind, handle: &Option<gpui::AnyWindowHandle>| handle.map(|h| (kind, h));
            one(OwnWindow::Notes, &meeting.documents)
                .into_iter()
                .chain(one(OwnWindow::MeetingSetup, &meeting.setup))
                .chain(one(OwnWindow::MeetingIndicator, &meeting.indicator))
                .chain(
                    meeting
                        .prompts
                        .iter()
                        .map(|handle| (OwnWindow::MeetingPrompt, *handle)),
                )
                .collect()
        })
        .unwrap_or_default();
    for (kind, handle) in meeting {
        windows.extend(probe_meeting_window(kind, handle, cx));
    }
    windows
}

/// `append_matching_webview_window_ids` (`window_exclusion.rs:120-193`), step
/// for step: our own windows whose canonical title a rule covers, by native
/// window number, the ones `CGWindowList` cannot see skipped (an id the capture
/// filter would not recognise anyway) and duplicates dropped.
fn append_own_excluded_window_ids(
    excluded: &mut Vec<scap_targets::WindowId>,
    windows: &[OwnWindowHandle],
    rules: &[crate::store::WindowExclusion],
) {
    for window in windows {
        let title = window.kind.title();
        if !matches_own_title(rules, title) {
            continue;
        }
        let Some(number) = window.number else {
            // Wayland gives clients no window ids, so every Cap window lands
            // here on every Linux Wayland recording.
            if cfg!(target_os = "linux") {
                tracing::debug!(title, "excluded Cap window has no native window id");
            } else {
                tracing::warn!(title, "excluded Cap window has no native window id");
            }
            continue;
        };
        let Ok(id) = number.to_string().parse::<scap_targets::WindowId>() else {
            tracing::warn!(title, number, "excluded Cap window has no usable window id");
            continue;
        };
        // `Window::from_id(&native_id).is_none()` (`:144-166`): a window that is
        // not in the window list has nothing for the content filter to exclude.
        // Loud when the window believes it is on screen, quiet when it is
        // merely hidden -- the same two log levels. Windows never lists this
        // process's own windows; display affinity excludes them instead.
        if scap_targets::Window::from_id(&id).is_none() {
            if window.visible && !cfg!(windows) {
                tracing::warn!(
                    title,
                    number,
                    "excluded Cap window is not visible to CGWindowList"
                );
            } else {
                tracing::debug!(title, number, "skipping a hidden excluded Cap window");
            }
            continue;
        }
        if excluded.contains(&id) {
            tracing::debug!(title, number, "excluded Cap window id already resolved");
            continue;
        }
        tracing::info!(title, number, "excluding a Cap window from the capture");
        excluded.push(id);
    }
}

/// `set_content_protected(..)` on a batch of our windows.
///
/// AppKit mutations re-enter gpui's own window callbacks, so the sharing-type
/// flips run from a spawned task on the retained handles -- the
/// [`platform::place_overlay_panel`] rule that
/// [`set_teleprompter_content_protection`] already follows.
fn apply_content_protection(
    windows: Vec<OwnWindowHandle>,
    hidden_for: impl Fn(OwnWindow) -> bool,
    cx: &mut App,
) {
    let work: Vec<_> = windows
        .into_iter()
        .filter_map(|window| {
            let hidden = hidden_for(window.kind);
            Some((window.kind, window.native?, hidden))
        })
        .collect();
    if work.is_empty() {
        return;
    }
    cx.spawn(async move |_| {
        for (kind, native, hidden) in &work {
            let sharing = platform::set_window_capture_hidden(native, *hidden);
            tracing::info!(?kind, hidden, sharing, "content protection");
        }
        // The sharing-type flips are one of the operations that provoke the
        // macOS 26 style-mask mutation on the main window (native buttons
        // materialize over the hand-drawn lights), and on the recording-end
        // path they race `show_main_window`'s own heal -- so heal again after
        // the flips, in the same task, where the ordering is certain.
        if let Some((_, native, _)) = work.iter().find(|(kind, _, _)| *kind == OwnWindow::Main) {
            platform::restore_borderless_style(native);
        }
    })
    .detach();
}

/// Whether screenshot UI can show during a recording and still stay out of
/// it: sharing type none on macOS, display affinity on Windows.
const SCREENSHOT_UI_EXCLUDABLE: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Screenshot UI (cards, Capture History, the screenshot picker and its HUD)
/// opened while a recording runs shows, but stays out of the recording.
/// Pins are the person's own content and stay capturable, so they never
/// come through here.
pub(crate) fn keep_out_of_recording(handle: impl Into<gpui::AnyWindowHandle>, cx: &mut App) {
    if SCREENSHOT_UI_EXCLUDABLE && RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        set_screenshot_ui_capture_hidden(vec![handle.into()], true, cx);
    }
}

/// The screenshot UI on screen now, beyond the cards (which keep their own
/// windows out through `screenshot_card::set_capture_excluded`).
fn screenshot_ui_windows(cx: &App) -> Vec<gpui::AnyWindowHandle> {
    let picker = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| *handle)
        .filter(|handle| {
            handle
                .read(cx)
                .is_ok_and(|overlay| overlay.recording_mode(cx) == Mode::Screenshot)
        })
        .map(Into::into);
    crate::capture_history::windows_on_screen(cx)
        .into_iter()
        .chain(picker)
        .collect()
}

fn set_screenshot_ui_capture_hidden(windows: Vec<gpui::AnyWindowHandle>, hidden: bool, cx: &mut App) {
    let natives: Vec<_> = windows
        .into_iter()
        .filter_map(|handle| {
            handle
                .update(cx, |_, window, _| platform::native_window(window))
                .ok()
                .flatten()
        })
        .collect();
    if natives.is_empty() {
        return;
    }
    // Sharing-type flips run with no gpui borrow held (see
    // `apply_content_protection`).
    cx.spawn(async move |_| {
        for native in &natives {
            let sharing = platform::set_window_capture_hidden(native, hidden);
            tracing::info!(hidden, sharing, "screenshot UI recording exclusion");
        }
    })
    .detach();
}

/// `apply_content_protection(&app, false)` in `clear_recording_state`
/// (`src-tauri/src/lib.rs:896-912`): every window back to
/// `NSWindowSharingType.ReadOnly` when the recording ends, the camera included
/// (that loop only ever *clears* the camera, `windows.rs:3393-3398`).
///
/// A permanently protected window is invisible on capture-based displays, which
/// is why the protection is scoped to a live recording in the first place.
/// Idempotent: a second call re-writes the same sharing type, so the overlap
/// with [`set_teleprompter_content_protection`] and
/// [`set_editor_content_protection`] is harmless.
pub fn restore_content_protection(cx: &mut App) {
    let windows = own_windows(cx);
    apply_content_protection(windows, |_| false, cx);
}

/// The Wayland app id and X11 class of every Cap window. It names the
/// installed `Cap.desktop`, which is how GNOME, KDE and Hyprland attach a
/// window to its launcher entry, icon and dock item; a window without it shows
/// up as an unnamed "Unknown" app.
#[cfg(target_os = "linux")]
pub(crate) const APP_ID: &str = "Cap";

/// The app id Cap's windows carry. GNOME Shell asks the portals' questions
/// (screenshot access) only for the focused app, matched as the window's app
/// id against the id Cap gave the portals, so a launch that named itself
/// `so.cap.Cap` there names its windows the same.
#[cfg(target_os = "linux")]
pub(crate) fn app_id() -> &'static str {
    if crate::linux_portal_id::windows_use_portal_app_id() {
        return crate::linux_portal_id::PORTAL_APP_ID;
    }
    APP_ID
}

#[cfg(target_os = "linux")]
fn clean_capture_supported(
    mode: RecordingMode,
    target: &ScreenCaptureTarget,
    camera_requested: bool,
    wayland: bool,
) -> bool {
    matches!(
        target,
        ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. }
    ) || (!wayland
        && mode == RecordingMode::Instant
        && camera_requested
        && matches!(target, ScreenCaptureTarget::Window { .. }))
}

#[cfg(target_os = "linux")]
fn linux_capture_bounds(
    target: &ScreenCaptureTarget,
) -> anyhow::Result<camera_window::LinuxCameraPhysicalRect> {
    let (display, crop) = cap_recording::target_to_display_and_crop(target)?;
    let position = display
        .raw_handle()
        .physical_position()
        .ok_or_else(|| anyhow::anyhow!("Capture display position is unavailable"))?;
    if matches!(target, ScreenCaptureTarget::Window { .. }) {
        let crop = crop.ok_or_else(|| anyhow::anyhow!("Capture window bounds are unavailable"))?;
        return linux_window_capture_bounds(
            position.x() + crop.position().x(),
            position.y() + crop.position().y(),
            crop.size().width(),
            crop.size().height(),
        );
    }
    let size = display
        .physical_size()
        .ok_or_else(|| anyhow::anyhow!("Capture display size is unavailable"))?;
    let (x, y, width, height) = cap_recording::sources::screen_capture::x11_capture_rect(
        position.x(),
        position.y(),
        size.width(),
        size.height(),
        crop.map(|crop| {
            (
                crop.position().x(),
                crop.position().y(),
                crop.size().width(),
                crop.size().height(),
            )
        }),
    )?;
    Ok(camera_window::LinuxCameraPhysicalRect {
        x,
        y,
        width,
        height,
    })
}

#[cfg(target_os = "linux")]
fn linux_window_capture_bounds(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> anyhow::Result<camera_window::LinuxCameraPhysicalRect> {
    anyhow::ensure!(
        [x, y, width, height]
            .iter()
            .all(|value| value.is_finite() && value.fract() == 0.0)
            && x >= f64::from(i32::MIN)
            && x <= f64::from(i32::MAX)
            && y >= f64::from(i32::MIN)
            && y <= f64::from(i32::MAX)
            && width >= 2.0
            && width <= f64::from(i32::MAX)
            && height >= 2.0
            && height <= f64::from(i32::MAX),
        "Capture window has invalid physical bounds"
    );
    Ok(camera_window::LinuxCameraPhysicalRect {
        x: x as i32,
        y: y as i32,
        width: width as u32,
        height: height as u32,
    })
}

#[cfg(target_os = "linux")]
fn linux_camera_presentation(
    snapshot: camera_window::LinuxCameraRecordingSnapshot,
    capture: camera_window::LinuxCameraPhysicalRect,
) -> anyhow::Result<cap_recording::instant_recording::LinuxCameraPresentation> {
    use crate::store::{BlurMode, CameraShape};
    use cap_recording::instant_recording::{
        LinuxCameraEffect, LinuxCameraPresentation, LinuxCameraRect, LinuxCameraShape,
    };

    let rect = snapshot.content_rect;
    let x = i64::from(rect.x) - i64::from(capture.x);
    let y = i64::from(rect.y) - i64::from(capture.y);
    anyhow::ensure!(
        x >= 0
            && y >= 0
            && x + i64::from(rect.width) <= i64::from(capture.width)
            && y + i64::from(rect.height) <= i64::from(capture.height),
        tr::dialog::capture::camera_outside_area()
    );
    let radius = snapshot.corner_radius_pixels.round();
    anyhow::ensure!(
        radius.is_finite() && radius >= 0.0 && f64::from(radius) <= f64::from(u32::MAX),
        "Camera preview has an invalid corner radius"
    );
    let shape = match snapshot.state.shape {
        CameraShape::Round if rect.width == rect.height => LinuxCameraShape::Round,
        CameraShape::Round if rect.width.abs_diff(rect.height) <= 1 => {
            LinuxCameraShape::RoundedRectangle {
                radius_pixels: rect.width.min(rect.height) / 2,
            }
        }
        CameraShape::Round => anyhow::bail!("Round camera preview has invalid physical bounds"),
        CameraShape::Square | CameraShape::Full => LinuxCameraShape::RoundedRectangle {
            radius_pixels: (radius as u32).min(rect.width.min(rect.height) / 2),
        },
    };
    let mut presentation = LinuxCameraPresentation {
        rect: LinuxCameraRect {
            x: u32::try_from(x)?,
            y: u32::try_from(y)?,
            width: rect.width,
            height: rect.height,
        },
        shape,
        mirrored: snapshot.state.mirrored,
        effect: LinuxCameraEffect::None,
    };
    presentation.validate(capture.width, capture.height)?;
    if snapshot.state.background_blur != BlurMode::Off {
        presentation.effect = LinuxCameraEffect::BackgroundBlur;
    }
    Ok(presentation)
}

/// The picture is drawn where its bubble sits, as a camera is.
#[cfg(target_os = "linux")]
fn refresh_linux_instant_picture(config: &mut StartConfig, cx: &mut App) -> anyhow::Result<()> {
    anyhow::ensure!(
        !cap_recording::screenshot::uses_wayland_portal(),
        tr::dialog::capture::camera_needs_x11()
    );
    let camera = cx
        .global::<AppWindows>()
        .camera
        .ok_or_else(|| anyhow::anyhow!(tr::dialog::capture::camera_preview_closed()))?;
    let snapshot = camera.update(cx, |camera, window, _| camera.recording_snapshot(window))??;
    let capture = linux_capture_bounds(&config.target)?;
    let presentation = linux_camera_presentation(snapshot, capture)?;
    config.linux_instant_picture = Some(crate::recording::LinuxInstantPictureRequest {
        presentation,
        reference_size: (capture.width, capture.height),
    });
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn refresh_linux_instant_camera(
    config: &mut StartConfig,
    cx: &mut App,
) -> anyhow::Result<()> {
    use crate::{feeds::Feeds, recording::LinuxInstantCameraRequest, store::BlurMode};
    use cap_recording::instant_recording::{LinuxCameraBlur, LinuxCameraProcessing};

    config.linux_instant_camera = None;
    config.linux_instant_picture = None;
    if config.mode != RecordingMode::Instant
        || matches!(config.target, ScreenCaptureTarget::CameraOnly)
    {
        return Ok(());
    }
    if config.camera.is_none() {
        if config.camera_picture.is_some() && !config.target.is_audio_only() {
            refresh_linux_instant_picture(config, cx)?;
        }
        return Ok(());
    }
    anyhow::ensure!(
        !cap_recording::screenshot::uses_wayland_portal(),
        tr::dialog::capture::camera_needs_x11()
    );
    let camera = cx
        .global::<AppWindows>()
        .camera
        .ok_or_else(|| anyhow::anyhow!(tr::dialog::capture::camera_preview_closed()))?;
    let snapshot = camera.update(cx, |camera, window, _| camera.recording_snapshot(window))??;
    let capture = linux_capture_bounds(&config.target)?;
    let presentation = linux_camera_presentation(snapshot, capture)?;
    let processing = Feeds::global(cx)
        .read(cx)
        .camera_processing_factory()
        .ok_or_else(|| anyhow::anyhow!("Wait for the selected camera preview before recording"))?;
    config.linux_instant_camera = Some(LinuxInstantCameraRequest {
        presentation,
        reference_size: (capture.width, capture.height),
        effects: LinuxCameraProcessing {
            mirrored: snapshot.state.mirrored,
            blur: match snapshot.state.background_blur {
                BlurMode::Off | BlurMode::Remove => LinuxCameraBlur::Off,
                BlurMode::Light => LinuxCameraBlur::Light,
                BlurMode::Heavy => LinuxCameraBlur::Heavy,
            },
        },
        processing,
    });
    Ok(())
}

pub(crate) fn clean_capture_camera_message(cx: &App) -> &'static str {
    #[cfg(target_os = "linux")]
    if cx
        .try_global::<AppWindows>()
        .and_then(|windows| windows.clean_capture.as_ref())
        .and_then(|lease| lease.config.as_ref())
        .is_some_and(|config| config.mode == RecordingMode::Instant)
    {
        return tr::dialog::capture::camera_notice_instant();
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
    tr::dialog::capture::camera_notice()
}

pub fn clean_capture_owned(cx: &App) -> bool {
    #[cfg(target_os = "linux")]
    {
        cx.try_global::<AppWindows>()
            .is_some_and(|windows| windows.clean_capture.is_some())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        false
    }
}

pub fn clean_capture_pending(cx: &App) -> bool {
    #[cfg(target_os = "linux")]
    {
        cx.try_global::<AppWindows>()
            .and_then(|windows| windows.clean_capture.as_ref())
            .is_some_and(|lease| {
                !lease.restoring && (!lease.gate.started || lease.countdown.is_some())
            })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        false
    }
}

/// Whether the start that just ended was stopped by closing the main window
/// during the Wayland countdown. Read once; a close older than a few seconds
/// no longer counts.
fn take_main_closed_during_count(cx: &mut App) -> bool {
    #[cfg(target_os = "linux")]
    {
        take_recent_close(
            &mut cx.global_mut::<AppWindows>().main_closed_during_count,
            std::time::Instant::now(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        false
    }
}

/// How long a close during the Wayland countdown keeps the stopped start
/// from reshowing the main window.
#[cfg(target_os = "linux")]
const MAIN_CLOSE_KEEPS_FOR: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(target_os = "linux")]
fn take_recent_close(slot: &mut Option<std::time::Instant>, now: std::time::Instant) -> bool {
    slot.take()
        .is_some_and(|at| now.saturating_duration_since(at) < MAIN_CLOSE_KEEPS_FOR)
}

pub fn clean_capture_countdown(cx: &App) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        cx.try_global::<AppWindows>()
            .and_then(|windows| windows.clean_capture.as_ref())
            .filter(|lease| !lease.restoring)
            .and_then(|lease| lease.countdown)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        None
    }
}

/// Whether the main window already showed this clean capture's countdown.
/// Read once by the recording start, so a later restart counts as before.
#[cfg(target_os = "linux")]
pub fn take_clean_capture_countdown_shown(cx: &mut App) -> bool {
    cx.has_global::<AppWindows>()
        && cx
            .global_mut::<AppWindows>()
            .clean_capture
            .as_mut()
            .is_some_and(|lease| std::mem::take(&mut lease.countdown_shown))
}

#[cfg(target_os = "linux")]
pub fn clean_capture_active(cx: &App) -> bool {
    cx.try_global::<AppWindows>()
        .and_then(|windows| windows.clean_capture.as_ref())
        .is_some_and(|lease| lease.gate.started)
}

pub fn clean_capture_shortcut_message(cx: &App) -> String {
    #[cfg(target_os = "linux")]
    {
        crate::hotkeys::clean_capture_stop_message(cx)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        String::new()
    }
}

#[cfg(target_os = "linux")]
pub fn notify_clean_capture_preflight(cx: &mut App) {
    let main = cx.global::<AppWindows>().main;
    let _ = main.update(cx, |_, _, cx| cx.notify());
}

#[cfg(target_os = "linux")]
fn clean_capture_generation_matches(generation: u64, cx: &App) -> bool {
    cx.try_global::<AppWindows>().is_some_and(|windows| {
        windows
            .clean_capture
            .as_ref()
            .is_some_and(|lease| lease.generation == generation)
            || windows
                .visible_capture
                .as_ref()
                .is_some_and(|visible| visible.stop_generation == Some(generation))
    })
}

#[cfg(target_os = "linux")]
pub fn handle_owned_clean_capture_shortcut(
    generation: u64,
    state: global_hotkey::HotKeyState,
    cx: &mut App,
) {
    if clean_capture_generation_matches(generation, cx) {
        handle_clean_capture_shortcut(state, cx);
    }
}

#[cfg(target_os = "linux")]
pub fn clean_capture_stop_unavailable(
    generation: u64,
    error: String,
    stop_was_ready: bool,
    cx: &mut App,
) {
    if !clean_capture_generation_matches(generation, cx) {
        return;
    }
    // A recording with its controls on screen keeps them: losing the extra
    // Stop control changes nothing else.
    if cx.global::<AppWindows>().clean_capture.is_none() {
        tracing::info!(%error, stop_was_ready, "the extra Stop control is gone; the controls still stop the recording");
        return;
    }
    if cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_some_and(|lease| lease.restoring)
    {
        return;
    }
    let session = RecordingSession::global(cx);
    if session.read(cx).phase == Phase::Idle {
        if visible_fallback_allowed(&error, stop_was_ready)
            && session.read(cx).editor_recording_target().is_none()
            && let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut()
            && !lease.gate.started
            && lease.config.is_some()
        {
            tracing::warn!(%error, "waiting for consent to include recording controls");
            lease.floating = Some(floating::Setup::Unprotected);
            notify_clean_capture_preflight(cx);
            return;
        }
        cancel_clean_capture(cx);
        report_clean_capture_error(anyhow::Error::msg(error), cx);
    } else {
        session.update(cx, |session, cx| {
            session.error = Some(error);
            session.stop(cx);
        });
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn confirm_unprotected_controls(cx: &mut App) {
    let inputs = CleanCaptureInputs::current(cx);
    let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() else {
        return;
    };
    if !matches!(lease.floating, Some(floating::Setup::Unprotected))
        || lease.gate.started
        || lease.restoring
    {
        return;
    }
    if inputs != lease.requested_inputs {
        cancel_clean_capture(cx);
        report_clean_capture_error(
            anyhow::anyhow!(tr::dialog::capture::devices_changed_before_start()),
            cx,
        );
        return;
    }
    let Some(config) = lease.config.take() else {
        return;
    };
    tracing::info!("recording with Cap's controls visible");
    if lease.wayland {
        lease.visible_fallback = Some(config);
        cancel_clean_capture(cx);
    } else {
        cancel_clean_capture(cx);
        if cx.global::<AppWindows>().clean_capture.is_none() {
            begin_recording_after_preflight(config, cx);
        }
    }
}

#[cfg(target_os = "linux")]
fn visible_fallback_allowed(error: &str, stop_was_ready: bool) -> bool {
    !stop_was_ready
        && !error.contains("could not be cleaned up safely")
        && !error.contains("cleanup is unconfirmed")
}

#[cfg(target_os = "linux")]
pub(crate) fn editor_must_wait_for_capture(cx: &mut App) -> bool {
    cx.has_global::<AppWindows>()
        && RecordingSession::try_global(cx).is_some()
        && defer_window_until_capture_safe(cx)
}

#[cfg(target_os = "linux")]
const DEFERRED_WINDOW_RETRY: std::time::Duration = std::time::Duration::from_millis(100);
#[cfg(target_os = "linux")]
const DEFERRED_WINDOW_RETRIES: u32 = 600;

#[cfg(target_os = "linux")]
pub(crate) fn window_capture_wait(cx: &App) -> bool {
    if cx
        .try_global::<AppWindows>()
        .and_then(|windows| windows.visible_capture.as_ref())
        .is_some_and(|visible| visible.x11_recorded.is_none())
        && let Some(session) = RecordingSession::try_global(cx)
    {
        let session = session.read(cx);
        if !matches!(
            visible_capture_window_gate(
                session.phase,
                session.pause_pending(),
                session.capture_stopped_for_editor(),
            ),
            VisibleCaptureWindowGate::Open
        ) {
            return true;
        }
    }
    if cx
        .try_global::<AppWindows>()
        .and_then(|windows| windows.clean_capture.as_ref())
        .is_some_and(|lease| lease.wayland && lease.gate.started)
        && let Some(session) = RecordingSession::try_global(cx)
        && !session.read(cx).clean_capture_controls_safe()
    {
        return true;
    }
    false
}

#[cfg(target_os = "linux")]
fn defer_window_until_capture_safe(cx: &mut App) -> bool {
    // The pause is not in effect yet: the window stays closed, and opens on
    // the next press with the recording paused.
    if pause_visible_capture_for_window(cx) {
        return true;
    }
    if !cx
        .try_global::<AppWindows>()
        .and_then(|windows| windows.clean_capture.as_ref())
        .is_some_and(|lease| lease.wayland && lease.gate.started)
    {
        return false;
    }
    let session = RecordingSession::global(cx);
    if session.read(cx).clean_capture_controls_safe() {
        return false;
    }
    if window_can_request_capture_pause(session.read(cx).mode(), session.read(cx).phase) {
        session.update(cx, |session, cx| session.show_clean_capture_controls(cx));
    }
    true
}

#[cfg(target_os = "linux")]
fn visible_capture_cleanup_wait(cx: &App) -> bool {
    cx.try_global::<AppWindows>()
        .and_then(|windows| windows.visible_capture.as_ref())
        .is_some_and(|visible| visible.x11_recorded.is_none())
        && RecordingSession::try_global(cx)
            .is_some_and(|session| matches!(session.read(cx).phase, Phase::Stopping | Phase::Idle))
}

#[cfg(target_os = "linux")]
fn defer_window_request(cx: &mut App, retry: impl FnMut(&mut App) + 'static) -> bool {
    let deferred = defer_window_until_capture_safe(cx);
    if deferred && visible_capture_cleanup_wait(cx) {
        schedule_window_after_capture(retry, cx);
    }
    deferred
}

#[cfg(target_os = "linux")]
fn schedule_window_after_capture(mut retry: impl FnMut(&mut App) + 'static, cx: &mut App) {
    cx.spawn(async move |cx| {
        for _ in 0..DEFERRED_WINDOW_RETRIES {
            cx.background_executor().timer(DEFERRED_WINDOW_RETRY).await;
            let step = cx.update(|cx| {
                if !cx.has_global::<AppWindows>() {
                    return None;
                }
                let phase = RecordingSession::try_global(cx).map(|session| session.read(cx).phase);
                if phase
                    .is_some_and(|phase| matches!(phase, Phase::Starting | Phase::Recording { .. }))
                {
                    return None;
                }
                Some(!window_capture_wait(cx))
            });
            match step {
                Some(true) => {
                    cx.update(|cx| retry(cx));
                    return;
                }
                Some(false) => {}
                None => return,
            }
        }
        tracing::warn!("a window request was dropped: capture did not settle");
    })
    .detach();
}

#[cfg(target_os = "linux")]
pub(crate) fn link_stop_prompt_safe(cx: &App) -> bool {
    let session = RecordingSession::global(cx);
    let session = session.read(cx);
    let controls_safe = !clean_capture_owned(cx) || session.clean_capture_controls_safe();
    !session.pause_unavailable()
        && link_stop_prompt_allowed(
            session.capture_target(),
            session.mode(),
            session.phase,
            controls_safe,
        )
}

#[cfg(target_os = "linux")]
fn link_stop_prompt_allowed(
    target: Option<&ScreenCaptureTarget>,
    mode: Option<RecordingMode>,
    phase: Phase,
    controls_safe: bool,
) -> bool {
    let Phase::Recording { paused } = phase else {
        return false;
    };
    controls_safe
        && match target {
            Some(ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. }) => {
                paused && mode == Some(RecordingMode::Studio)
            }
            Some(
                ScreenCaptureTarget::Window { .. }
                | ScreenCaptureTarget::CameraOnly
                | ScreenCaptureTarget::AudioOnly,
            ) => true,
            None => false,
        }
}

#[cfg(target_os = "linux")]
fn window_can_request_capture_pause(mode: Option<RecordingMode>, phase: Phase) -> bool {
    mode == Some(RecordingMode::Studio) && matches!(phase, Phase::Recording { .. })
}

#[cfg(target_os = "linux")]
fn x11_window_visible(window: &gpui::Window) -> anyhow::Result<bool> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::protocol::xproto::{ConnectionExt, MapState};
    let id = match HasWindowHandle::window_handle(window)?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => anyhow::bail!("Clean Studio capture requires an X11 window."),
    };
    let (connection, _) = x11rb::connect(None)?;
    Ok(connection.get_window_attributes(id)?.reply()?.map_state == MapState::VIEWABLE)
}

#[cfg(target_os = "linux")]
fn prepare_clean_capture(config: StartConfig, cx: &mut App) -> anyhow::Result<()> {
    cx.global_mut::<AppWindows>().main_closed_during_count = None;
    if cx.global::<AppWindows>().controls.is_some() {
        anyhow::bail!("Close the previous recording controls before starting a clean capture.");
    }
    let main = cx.global::<AppWindows>().main;
    let wayland = cap_recording::screenshot::uses_wayland_portal();
    let main_was_visible = main.update(cx, |_, window, _| {
        if wayland {
            window.retained_visibility().ok_or_else(|| {
                anyhow::anyhow!(
                    "The window backend cannot retain and acknowledge capture visibility"
                )
            })
        } else {
            x11_window_visible(window)
        }
    })??;
    let requested_inputs = CleanCaptureInputs::current(cx);
    let generation = cx
        .global::<AppWindows>()
        .clean_capture_generation
        .wrapping_add(1);
    let candidate = floating::candidate(&config, wayland);
    if candidate.is_none() {
        crate::hotkeys::reserve_clean_capture_stop(generation, wayland, cx)?;
    }
    let windows = cx.global_mut::<AppWindows>();
    windows.clean_capture_generation = generation;
    windows.clean_capture = Some(CleanCaptureUi {
        floating: candidate.map(floating::Setup::Checking),
        generation: windows.clean_capture_generation,
        config: Some(config),
        gate: CleanCaptureGate::default(),
        camera: None,
        camera_was_visible: false,
        main_was_visible,
        requested_inputs,
        preview_was_rendering: None,
        wayland,
        restoring: false,
        restoration_error: None,
        visible_fallback: None,
        keep_main_away: false,
        countdown: None,
        countdown_shown: false,
        count_after_grant: None,
        counting_after_grant: false,
        retained_windows: if wayland {
            vec![(main.into(), main_was_visible)]
        } else {
            Vec::new()
        },
    });
    close_target_overlays(cx);
    let shown = main.update(cx, |_, window, cx| {
        if wayland {
            observe_visibility(window.set_retained_visibility(true)?, true, cx);
        } else {
            platform::set_x11_window_visible(window, true)?;
        }
        window.activate_window();
        cx.notify();
        Ok::<_, anyhow::Error>(())
    });
    if let Err(error) = shown.and_then(|result| result) {
        restore_clean_capture_ui(cx);
        return Err(error);
    }
    if let Some(backend) = candidate {
        floating::check(backend, generation, cx);
    }
    Ok(())
}

pub fn cancel_clean_capture(cx: &mut App) {
    #[cfg(target_os = "linux")]
    cancel_clean_capture_with(true, cx);
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
}

/// `keep_main`: a start cancelled during its countdown leaves the main window
/// on screen, as any cancelled start does. Closing the window passes false.
#[cfg(target_os = "linux")]
fn cancel_clean_capture_with(keep_main: bool, cx: &mut App) {
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && RecordingSession::global(cx).read(cx).instant_cleanup_safe()
    {
        let main: gpui::AnyWindowHandle = cx.global::<AppWindows>().main.into();
        if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut()
            && let Some(shown) = lease.cancel_main_visibility(keep_main)
        {
            lease.restore_main_as(shown, |handle| handle == main);
        }
        restore_clean_capture_ui(cx);
        abort_editor_recording_flow(cx);
    }
}

#[cfg(target_os = "linux")]
fn clean_capture_awaiting_start(generation: u64, cx: &App) -> bool {
    cx.try_global::<AppWindows>().is_some_and(|windows| {
        windows.clean_capture.as_ref().is_some_and(|lease| {
            lease.generation == generation && !lease.restoring && lease.restoration_error.is_none()
        })
    })
}

#[cfg(target_os = "linux")]
fn fail_clean_capture_preflight(error: anyhow::Error, cx: &mut App) {
    let main: gpui::AnyWindowHandle = cx.global::<AppWindows>().main.into();
    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
        lease.keep_main_away = false;
        lease.restore_main_as(true, |handle| handle == main);
    }
    restore_clean_capture_ui(cx);
    report_clean_capture_error(error, cx);
}

#[cfg(target_os = "linux")]
fn report_clean_capture_error(error: anyhow::Error, cx: &mut App) {
    tracing::error!(%error, "clean capture preflight failed");
    RecordingSession::global(cx).update(cx, |session, cx| {
        session.error = Some(error.to_string());
        cx.notify();
    });
    show_main_window_after_capture_pause(cx);
    abort_editor_recording_flow(cx);
}

#[cfg(target_os = "linux")]
pub type CleanVisibility = futures_util::future::BoxFuture<'static, anyhow::Result<()>>;

/// The gpui fork's error for a retained visibility request replaced by a newer
/// one (`apps/desktop-gpui/patches/zed-linux.patch`).
#[cfg(target_os = "linux")]
const VISIBILITY_SUPERSEDED: &str = "Window visibility request superseded";

#[cfg(target_os = "linux")]
fn observe_visibility<F, E>(receipt: F, visible: bool, cx: &mut App)
where
    F: std::future::Future<Output = Result<anyhow::Result<(u64, bool)>, E>> + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    let task = gpui_tokio::Tokio::spawn(cx, async move {
        let (_, acknowledged) =
            tokio::time::timeout(std::time::Duration::from_secs(3), receipt).await???;
        anyhow::ensure!(
            acknowledged == visible,
            "Unexpected retained visibility acknowledgement"
        );
        Ok::<_, anyhow::Error>(())
    });
    cx.spawn(async move |_| {
        if let Err(error) = task
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result.map_err(|error| error.to_string()))
        {
            // A newer show or hide replaced this one and reports for itself.
            if error == VISIBILITY_SUPERSEDED {
                tracing::debug!(visible, "retained window visibility request superseded");
                return;
            }
            tracing::error!(%error, "Could not restore retained window visibility");
        }
    })
    .detach();
}

#[cfg(target_os = "linux")]
pub fn hide_clean_capture_main(cx: &mut App) -> anyhow::Result<CleanVisibility> {
    if cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_some_and(|lease| lease.wayland)
    {
        return hide_retained_capture_windows(cx);
    }
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |_, window, _| {
        platform::set_x11_window_visible(window, false)
    })??;
    Ok(Box::pin(async { Ok(()) }))
}

#[cfg(target_os = "linux")]
fn hide_retained_capture_windows(cx: &mut App) -> anyhow::Result<CleanVisibility> {
    // The Area recording's outline stays up: it is drawn outside the area.
    let excluded = floating::excluded_window(cx);
    let handles: Vec<_> = cx
        .windows()
        .into_iter()
        .filter(|handle| Some(handle.window_id()) != excluded)
        .filter(|handle| !crate::target_overlay::recording_outline::is_outline(*handle, cx))
        .collect();
    let main = cx.global::<AppWindows>().main.window_id();
    let mut visible = Vec::new();
    for handle in handles {
        // A window that cannot report its visibility (a pin or the card
        // stack, layer-shell surfaces on KDE and wlroots, or a window with a
        // popup or dialog open on it) stays on screen, and in the recording,
        // rather than stop the recording. The main window must not be in the
        // recording, so it still stops it.
        let Some(was_visible) = handle.update(cx, |_, window, _| window.retained_visibility())?
        else {
            anyhow::ensure!(
                handle.window_id() != main,
                "A Cap window cannot acknowledge clean capture visibility"
            );
            tracing::info!("a Cap window that cannot be hidden stays on screen for the capture");
            continue;
        };
        visible.push((handle, was_visible));
    }
    let lease = cx
        .global_mut::<AppWindows>()
        .clean_capture
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("The capture visibility lease ended"))?;
    for &(handle, was_visible) in &visible {
        if !lease
            .retained_windows
            .iter()
            .any(|(saved, _)| *saved == handle)
        {
            lease.retained_windows.push((handle, was_visible));
        }
    }
    let mut receipts = Vec::new();
    for (handle, _) in visible {
        receipts.push(handle.update(cx, |_, window, _| window.set_retained_visibility(false))??);
    }
    Ok(Box::pin(async move {
        tokio::time::timeout(std::time::Duration::from_secs(3), async move {
            for receipt in receipts {
                let (_, visible) = receipt.await??;
                anyhow::ensure!(
                    !visible,
                    "The compositor did not acknowledge hiding a Cap window"
                );
            }
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }))
}

#[cfg(target_os = "linux")]
fn hide_clean_capture_ui(cx: &mut App) -> anyhow::Result<CleanVisibility> {
    let wayland = cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Clean capture is no longer waiting to start"))?
        .wayland;
    let camera = cx.global::<AppWindows>().camera;
    let camera_was_visible = if wayland {
        false
    } else {
        match camera {
            Some(camera) => camera.update(cx, |_, window, _| x11_window_visible(window))??,
            None => false,
        }
    };
    let preview_was_rendering = crate::feeds::Feeds::global(cx)
        .read(cx)
        .set_camera_preview_rendering(false);
    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
        lease.remember_camera(camera, camera_was_visible, preview_was_rendering);
    }
    if let Some(camera) = camera.filter(|_| camera_was_visible) {
        camera.update(cx, |_, window, _| {
            platform::set_x11_window_visible(window, false)
        })??;
    }
    hide_clean_capture_main(cx)
}

#[cfg(target_os = "linux")]
async fn acknowledge_restored_windows<F, E>(
    receipts: Vec<(bool, F)>,
    mut errors: Vec<String>,
) -> Result<(), String>
where
    F: std::future::Future<Output = Result<anyhow::Result<(u64, bool)>, E>>,
    E: std::fmt::Display,
{
    for (expected, receipt) in receipts {
        match receipt.await {
            Ok(Ok((_, visible))) if visible == expected => {}
            Ok(Ok(_)) => errors.push("A restored window acknowledged the wrong visibility".into()),
            // A newer show or hide on the same window replaces this waiter and
            // reports its own acknowledgement; failing cleanup here would lock
            // out future recordings behind a stale request.
            Ok(Err(error)) if error.to_string() == VISIBILITY_SUPERSEDED => {
                tracing::debug!(expected, "restored window visibility request superseded");
            }
            Ok(Err(error)) => errors.push(error.to_string()),
            Err(error) => errors.push(error.to_string()),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(target_os = "linux")]
fn begin_retained_capture_restore(cx: &mut App) {
    let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() else {
        return;
    };
    if !lease.begin_restore() {
        return;
    }
    let generation = lease.generation;
    let windows = lease.retained_windows.clone();
    let rendering = lease.preview_was_rendering;
    let keep_main_away = lease.keep_main_away;
    crate::hotkeys::clean_capture_stop_ended(generation, cx);
    if let Some(rendering) = rendering {
        crate::feeds::Feeds::global(cx)
            .read(cx)
            .set_camera_preview_rendering(rendering);
    }
    let main: gpui::AnyWindowHandle = cx.global::<AppWindows>().main.into();
    let mut receipts = Vec::new();
    let mut errors = Vec::new();
    for (handle, visible) in windows {
        let visible = if handle == main {
            restored_main_visibility(visible, keep_main_away)
        } else {
            visible
        };
        match handle
            .update(cx, |_, window, _| {
                let receipt = window.set_retained_visibility(visible)?;
                window.refresh();
                Ok::<_, anyhow::Error>(receipt)
            })
            .and_then(|result| result)
        {
            Ok(receipt) => receipts.push((visible, receipt)),
            Err(error) => errors.push(error.to_string()),
        }
    }
    let visibility = gpui_tokio::Tokio::spawn(cx, async move {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            acknowledge_restored_windows(receipts, errors),
        )
        .await
        .map_err(|_| {
            "Window restoration has not been acknowledged; its lease remains owned".to_string()
        })?
    });
    cx.spawn(async move |cx| {
        let visibility = visibility.await.map_err(|error| error.to_string()).and_then(|result| result);
        let result = match visibility {
            Ok(()) => {
                let cleanup = cx.update(|cx| {
                    if !clean_capture_generation_matches(generation, cx) { return None; }
                    let cleanup = crate::hotkeys::begin_wayland_stop_cleanup(cx);
                    Some(gpui_tokio::Tokio::spawn(cx, cleanup))
                });
                match cleanup {
                    Some(cleanup) => cleanup.await.map_err(|error| error.to_string()).and_then(|result| result),
                    None => return,
                }
            }
            Err(error) => Err(error),
        };
        cx.update(|cx| {
            if !clean_capture_generation_matches(generation, cx) { return; }
            match result {
                Ok(()) => {
                    tracing::info!("recording UI restored after a clean capture");
                    crate::hotkeys::complete_clean_capture_stop(generation, cx);
                    let restored = cx.global_mut::<AppWindows>().clean_capture.take();
                    update_camera_presentation(true, cx);
                    RecordingSession::global(cx).update(cx, |_, cx| cx.notify());
                    if let Some(config) = restored.and_then(|lease| lease.visible_fallback) {
                        begin_recording_after_preflight(config, cx);
                    }
                }
                Err(error) => {
                    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
                        lease.restoration_error = Some(error.clone());
                        // A later retry only brings the windows back; it does
                        // not start a recording nobody is asking for any more.
                        lease.visible_fallback = None;
                    }
                    tracing::error!(%error, "Recording UI restoration or Stop cleanup is unconfirmed");
                    RecordingSession::global(cx).update(cx, |session, cx| {
                        session.error = Some(tr::dialog::capture::cleanup_incomplete(error));
                        cx.notify();
                    });
                }
            }
        });
    }).detach();
}

#[cfg(target_os = "linux")]
fn restore_clean_capture_ui(cx: &mut App) -> bool {
    if !RecordingSession::global(cx).read(cx).instant_cleanup_safe() {
        return false;
    }
    floating::finish(cx);
    let main: gpui::AnyWindowHandle = cx.global::<AppWindows>().main.into();
    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut()
        && lease.counting_after_grant
    {
        lease.restore_main_as(true, |handle| handle == main);
        lease.counting_after_grant = false;
    }
    if cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_some_and(|lease| lease.wayland)
    {
        begin_retained_capture_restore(cx);
        return false;
    }
    let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.take() else {
        return true;
    };
    crate::hotkeys::release_clean_capture_stop(cx);
    if let Some(rendering) = lease.preview_was_rendering {
        // Camera selection does not reset the shared render flag owned by this lease.
        crate::feeds::Feeds::global(cx)
            .read(cx)
            .set_camera_preview_rendering(rendering);
    }
    if lease.camera_was_visible
        && let Some(camera) = lease.camera
        && cx.global::<AppWindows>().camera == Some(camera)
    {
        let result = camera.update(cx, |_, window, cx| {
            platform::set_x11_window_visible(window, true)?;
            cx.notify();
            Ok::<_, anyhow::Error>(())
        });
        if let Err(error) = result.and_then(|result| result) {
            tracing::warn!(%error, "could not restore the camera preview");
        }
    }
    let main = cx.global::<AppWindows>().main;
    let main_visible = restored_main_visibility(lease.main_was_visible, lease.keep_main_away);
    let result = main.update(cx, |_, window, cx| {
        platform::set_x11_window_visible(window, main_visible)?;
        cx.notify();
        Ok::<_, anyhow::Error>(())
    });
    if let Err(error) = result.and_then(|result| result) {
        tracing::warn!(%error, "could not restore the main window");
    }
    update_camera_presentation(true, cx);
    tracing::info!("recording UI restored after a clean capture");
    true
}

/// The lease gives the main window back only when the finished recording
/// would show it: Cap stays away after an Instant recording or a deletion
/// the person set to leave it away. Launching Cap again brings it back.
#[cfg(target_os = "linux")]
fn keep_main_away_after_recording(session: &Entity<RecordingSession>, cx: &mut App) {
    let session = session.read(cx);
    let keep = main_stays_away_after(
        session.finished_instant,
        session.deleted_recording,
        &crate::store::GeneralSettings::load(),
        deletion_away_chosen(),
    );
    if keep && let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
        lease.keep_main_away = true;
    }
}

#[cfg(target_os = "linux")]
fn main_stays_away_after(
    finished_instant: bool,
    deleted: bool,
    settings: &crate::store::GeneralSettings,
    deletion_chosen: bool,
) -> bool {
    (finished_instant
        && settings.post_instant_behaviour() != crate::store::PostInstantBehaviour::ShowCap
        && instant_away_chosen(settings))
        || (deleted
            && settings.post_deletion_behaviour == crate::store::PostDeletionBehaviour::DoNothing
            && deletion_chosen)
}

// Linux has no Dock (and often no tray) to bring a hidden main window back,
// so it stays away only when the person picked that outcome in Settings;
// the defaults keep showing it. Every Instant choice stores
// `showMainWindowAfterInstantRecording`, and a deletion choice stores
// `postDeletionBehaviour`.
#[cfg(target_os = "linux")]
fn instant_away_chosen(settings: &crate::store::GeneralSettings) -> bool {
    settings.show_main_window_after_instant.is_some()
}

#[cfg(not(target_os = "linux"))]
fn instant_away_chosen(_settings: &crate::store::GeneralSettings) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn deletion_away_chosen() -> bool {
    crate::store::store_section(crate::store::GENERAL_SETTINGS)
        .contains_key("postDeletionBehaviour")
}

#[cfg(not(target_os = "linux"))]
fn deletion_away_chosen() -> bool {
    true
}

#[cfg(target_os = "linux")]
fn restored_main_visibility(was_visible: bool, keep_main_away: bool) -> bool {
    was_visible && !keep_main_away
}

#[cfg(target_os = "linux")]
fn main_window_on_screen(window: &gpui::Window) -> bool {
    match window.retained_visibility() {
        Some(visible) => visible,
        None => x11_window_visible(window).unwrap_or(true),
    }
}

#[cfg(not(target_os = "linux"))]
fn main_window_on_screen(window: &gpui::Window) -> bool {
    // Windows counts a minimised window as visible.
    platform::window_is_visible(window) && !platform::window_is_minimized(window)
}

#[cfg(target_os = "linux")]
pub fn handle_clean_capture_shortcut(state: global_hotkey::HotKeyState, cx: &mut App) {
    if cx.global::<AppWindows>().clean_capture.is_none()
        && cx.global::<AppWindows>().visible_capture.is_some()
    {
        if state == global_hotkey::HotKeyState::Pressed {
            let session = RecordingSession::global(cx);
            if session.read(cx).phase != Phase::Idle {
                tracing::info!("Ctrl+Shift+F9 stops a recording with its controls on screen");
                session.update(cx, |session, cx| session.stop(cx));
            }
        }
        return;
    }
    let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() else {
        return;
    };
    if lease.restoring {
        return;
    }
    if lease.floating.is_some() && !lease.gate.started {
        return;
    }
    let Some(action) = lease.gate.shortcut(state) else {
        return;
    };
    if action == CleanCaptureAction::Stop {
        if RecordingSession::global(cx).read(cx).phase == Phase::Idle {
            cancel_clean_capture(cx);
        } else {
            RecordingSession::global(cx).update(cx, |session, cx| session.stop(cx));
        }
        return;
    }
    start_clean_capture(cx);
}

#[cfg(target_os = "linux")]
fn start_clean_capture(cx: &mut App) {
    let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() else {
        return;
    };
    let generation = lease.generation;
    let Some(mut config) = lease.config.take() else {
        return;
    };
    let current_inputs = CleanCaptureInputs::current(cx);
    if cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_none_or(|lease| lease.requested_inputs != current_inputs)
    {
        fail_clean_capture_preflight(anyhow::anyhow!(tr::dialog::capture::devices_changed()), cx);
        return;
    }
    if let Err(error) = refresh_linux_instant_camera(&mut config, cx) {
        fail_clean_capture_preflight(error, cx);
        return;
    }
    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
        lease.config = Some(config);
    }
    let countdown = crate::store::GeneralSettings::load()
        .recording_countdown
        .unwrap_or(0);
    let wayland = cx
        .global::<AppWindows>()
        .clean_capture
        .as_ref()
        .is_some_and(|lease| lease.wayland);
    if floating::active(cx) {
        // Xfwm cannot paint the bar until the first protected frame arrives.
        if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
            lease.count_after_grant = Some(countdown);
        }
        hide_and_begin_clean_capture(generation, cx);
        return;
    }
    if countdown > 0 {
        if wayland {
            // The share dialog comes first; the recording start counts down
            // after it and hides Cap at zero.
            let config = cx
                .global_mut::<AppWindows>()
                .clean_capture
                .as_mut()
                .and_then(|lease| {
                    lease.count_after_grant = Some(countdown);
                    lease.take_start_config(generation)
                });
            if let Some(config) = config {
                begin_recording_after_preflight(config, cx);
            }
            return;
        }
        show_clean_capture_countdown(generation, countdown, cx);
        return;
    }
    hide_and_begin_clean_capture(generation, cx);
}

#[cfg(target_os = "linux")]
pub fn take_count_after_grant(countdown: u32, cx: &mut App) -> Option<u32> {
    if !cx.has_global::<AppWindows>() {
        return None;
    }
    let windows = cx.global_mut::<AppWindows>();
    if let Some(lease) = windows.clean_capture.as_mut() {
        let seconds = lease.count_after_grant.take()?;
        lease.counting_after_grant = true;
        return Some(seconds);
    }
    let visible = windows.visible_capture.as_ref()?;
    visible_count_after_grant(visible.desktop, countdown)
}

#[cfg(target_os = "linux")]
fn visible_count_after_grant(
    desktop: crate::linux_controls_place::Desktop,
    seconds: u32,
) -> Option<u32> {
    (desktop != crate::linux_controls_place::Desktop::X11 && seconds > 0).then_some(seconds)
}

#[cfg(target_os = "linux")]
pub fn end_clean_capture_count(cx: &mut App) {
    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
        lease.counting_after_grant = false;
    }
}

#[cfg(target_os = "linux")]
pub fn finish_count_after_grant(cx: &mut App) -> anyhow::Result<CleanVisibility> {
    if let Some(visible) = cx.global::<AppWindows>().visible_capture.as_ref() {
        // visible_capture_before_arm already hid the other windows on the granted display.
        anyhow::ensure!(
            visible.shared.is_some(),
            "Screen share is no longer confirmed"
        );
        return Ok(Box::pin(async { Ok(()) }));
    }
    // As put_main_window_away_for_recording marks it on every other start.
    cx.global_mut::<AppWindows>().main_hidden_by_app = true;
    hide_clean_capture_ui(cx)
}

#[cfg(target_os = "linux")]
pub(crate) fn countdown_controls_clear(cx: &mut App) -> bool {
    use crate::linux_controls_place::Desktop;
    let windows = cx.global::<AppWindows>();
    let Some(visible) = windows.visible_capture.as_ref() else {
        return windows.clean_capture.is_some();
    };
    let (Some(shared), Some(controls)) = (visible.shared.clone(), windows.controls) else {
        return false;
    };
    if visible.desktop != Desktop::Placed {
        return true;
    }
    let outputs = visible.outputs.clone();
    window_capture_displays(controls.into(), &outputs, cx)
        .is_some_and(|on| !on.is_empty() && !on.contains(&shared))
}

/// Counts down in the main window while Cap is still on screen, then hides
/// it and starts at zero. Cancel, the Stop control or closing the window
/// during the count leave nothing recorded.
#[cfg(target_os = "linux")]
fn show_clean_capture_countdown(generation: u64, seconds: u32, cx: &mut App) {
    let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() else {
        return;
    };
    lease.countdown = Some(seconds);
    notify_clean_capture_preflight(cx);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let remaining = cx.update(|cx| {
                let remaining = cx
                    .global_mut::<AppWindows>()
                    .clean_capture
                    .as_mut()
                    .and_then(|lease| lease.countdown_tick(generation));
                if remaining.is_some() {
                    notify_clean_capture_preflight(cx);
                }
                if remaining == Some(0) {
                    hide_and_begin_clean_capture(generation, cx);
                }
                remaining
            });
            if remaining.is_none_or(|remaining| remaining == 0) {
                return;
            }
        }
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn hide_and_begin_clean_capture(generation: u64, cx: &mut App) {
    let visibility = match hide_clean_capture_ui(cx) {
        Ok(visibility) => visibility,
        Err(error) => {
            fail_clean_capture_preflight(error, cx);
            return;
        }
    };
    let visibility = gpui_tokio::Tokio::spawn(cx, visibility);
    cx.spawn(async move |cx| {
        let result = visibility
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result);
        if let Err(error) = result {
            cx.update(|cx| {
                if clean_capture_awaiting_start(generation, cx) {
                    fail_clean_capture_preflight(error, cx);
                }
            });
            return;
        }
        cx.background_executor()
            .timer(std::time::Duration::from_millis(150))
            .await;
        cx.update(|cx| {
            let current_inputs = CleanCaptureInputs::current(cx);
            if cx
                .global::<AppWindows>()
                .clean_capture
                .as_ref()
                .is_some_and(|lease| {
                    lease.generation == generation
                        && !lease.restoring
                        && lease.requested_inputs != current_inputs
                })
            {
                fail_clean_capture_preflight(
                    anyhow::anyhow!(tr::dialog::capture::devices_changed_before_start()),
                    cx,
                );
                return;
            }
            let config = cx
                .global_mut::<AppWindows>()
                .clean_capture
                .as_mut()
                .and_then(|lease| lease.take_start_config(generation));
            if let Some(config) = config {
                begin_recording_after_preflight(config, cx);
            }
        });
    })
    .detach();
}

/// A display or area recording that keeps Cap's controls on screen, where the
/// video cannot show them, instead of hiding Cap for the whole recording.
#[cfg(target_os = "linux")]
struct VisibleCapture {
    desktop: crate::linux_controls_place::Desktop,
    /// The display Cap was asked to record. On Wayland the screen-sharing
    /// dialog can pick another, so the share itself is checked before the
    /// recording is armed.
    display: scap_targets::Display,
    area: bool,
    place: crate::linux_controls_place::Place<scap_targets::DisplayId>,
    /// X11: what is recorded, in physical pixels.
    x11_recorded: Option<camera_window::LinuxCameraPhysicalRect>,
    /// The display the share turned out to be, once the portal said.
    shared: Option<scap_targets::DisplayId>,
    /// Windows put away for this recording, back when it ends.
    hidden: Vec<gpui::AnyWindowHandle>,
    /// Wayland outputs and the displays they show.
    outputs: OutputMap,
    /// Capture pixels per gpui point (X11 at 2x: 2).
    capture_scale: f64,
    /// The temporary Stop control reserved for this recording, by generation.
    stop_generation: Option<u64>,
    /// The start as asked for, to run again with Cap hidden if the share
    /// turns out to be the controls' display.
    config: StartConfig,
}

#[cfg(target_os = "linux")]
fn capture_screens() -> Vec<crate::linux_controls_place::Screen<scap_targets::DisplayId>> {
    use crate::linux_controls_place::{Rect, Screen};
    scap_targets::Display::list()
        .into_iter()
        .filter_map(|display| {
            let bounds = display.raw_handle().logical_bounds()?;
            Some(Screen {
                id: display.id(),
                bounds: Rect::new(
                    bounds.position().x(),
                    bounds.position().y(),
                    bounds.size().width(),
                    bounds.size().height(),
                ),
            })
        })
        .collect()
}

/// Each Wayland output with the capture display it shows. Built once per
/// recording: listing displays opens a connection to the compositor.
#[cfg(target_os = "linux")]
type OutputMap = Vec<(gpui::DisplayId, scap_targets::DisplayId)>;

#[cfg(target_os = "linux")]
fn output_map(cx: &App) -> Option<OutputMap> {
    scap_targets::Display::list()
        .into_iter()
        .map(|display| {
            platform_display_for_capture(&display, cx).map(|output| (output.id(), display.id()))
        })
        .collect()
}

/// The capture displays a window is on (Wayland), from the outputs it has
/// entered. `None` where the window cannot say, or is on an output Cap
/// cannot vouch for.
#[cfg(target_os = "linux")]
fn window_capture_displays(
    window: gpui::AnyWindowHandle,
    outputs: &OutputMap,
    cx: &mut App,
) -> Option<Vec<scap_targets::DisplayId>> {
    let entered = window
        .update(cx, |_, window, _| window.entered_displays())
        .ok()
        .flatten()?;
    entered
        .iter()
        .map(|output| {
            outputs
                .iter()
                .find(|(candidate, _)| candidate == output)
                .map(|(_, display)| display.clone())
        })
        .collect()
}

/// The display the person is working on: the main window's.
#[cfg(target_os = "linux")]
fn display_in_use(
    wayland: bool,
    outputs: &OutputMap,
    cx: &mut App,
) -> Option<scap_targets::DisplayId> {
    let main = cx.global::<AppWindows>().main;
    if wayland {
        let displays = window_capture_displays(main.into(), outputs, cx)?;
        let [only] = displays.as_slice() else {
            return None;
        };
        return Some(only.clone());
    }
    let (bounds, scale) = main
        .update(cx, |_, window, _| {
            (
                window.bounds(),
                crate::target_overlay::capture_scale_factor(window),
            )
        })
        .ok()?;
    camera_window::display_for_point(
        f64::from(f32::from(bounds.origin.x + bounds.size.width / 2.)),
        f64::from(f32::from(bounds.origin.y + bounds.size.height / 2.)),
        f64::from(scale),
    )
    .map(|display| display.id())
}

/// The X11 window's frame on the root window, in physical pixels.
#[cfg(target_os = "linux")]
fn x11_root_rect(window: &gpui::Window) -> Option<crate::linux_controls_place::Rect> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let id = platform::x11_window_id(window)?;
    let (connection, _) = x11rb::connect(None).ok()?;
    let geometry = connection.get_geometry(id).ok()?.reply().ok()?;
    let origin = connection
        .translate_coordinates(id, geometry.root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    Some(crate::linux_controls_place::Rect::new(
        f64::from(origin.dst_x),
        f64::from(origin.dst_y),
        f64::from(geometry.width),
        f64::from(geometry.height),
    ))
}

/// How the controls' window opens for a visible capture.
#[cfg(target_os = "linux")]
struct VisibleControlsWindow {
    bounds: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
    /// A layer-shell overlay where the desktop has one; the usual popup
    /// elsewhere.
    kind: Option<WindowKind>,
    /// GNOME places a new window itself, on the display in use. A window
    /// opened full screen goes to the output it names, and stays on that
    /// output when it leaves full screen.
    pin_to_output: bool,
}

#[cfg(target_os = "linux")]
fn controls_window_for(
    desktop: crate::linux_controls_place::Desktop,
    place: &crate::linux_controls_place::Place<scap_targets::DisplayId>,
    scale: f64,
    height: f32,
    cx: &App,
) -> Option<VisibleControlsWindow> {
    use crate::linux_controls_place::{Desktop, Place, to_points};
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};

    let size = size(px(CONTROLS_WIDTH), px(height));
    let screen = scap_targets::Display::from_id(place.screen())?;
    match (desktop, place) {
        (Desktop::X11, Place::At { origin, .. }) => {
            let (x, y) = to_points(*origin, scale);
            Some(VisibleControlsWindow {
                bounds: Bounds {
                    origin: point(
                        px(x as f32),
                        px((y + f64::from(CONTROLS_HEIGHT - height)) as f32),
                    ),
                    size,
                },
                display_id: None,
                kind: None,
                pin_to_output: false,
            })
        }
        (Desktop::LayerShell, Place::At { origin, .. }) => {
            let output = platform_display_for_capture(&screen, cx)?;
            let display = screen.raw_handle().logical_bounds()?;
            let (left, top) = to_points(
                (
                    origin.0 - display.position().x(),
                    origin.1 - display.position().y(),
                ),
                scale,
            );
            let left = left.round() as f32;
            let top = (top + f64::from(CONTROLS_HEIGHT - height)).round() as f32;
            Some(VisibleControlsWindow {
                bounds: Bounds {
                    origin: point(px(origin.0 as f32), px(origin.1 as f32)),
                    size,
                },
                display_id: Some(output.id()),
                kind: Some(WindowKind::LayerShell(LayerShellOptions {
                    namespace: "cap-recording-controls".into(),
                    layer: Layer::Overlay,
                    anchor: Anchor::TOP | Anchor::LEFT,
                    margin: Some((px(top), px(0.), px(0.), px(left))),
                    keyboard_interactivity: KeyboardInteractivity::None,
                    ..Default::default()
                })),
                pin_to_output: false,
            })
        }
        (Desktop::Placed, Place::OnScreen { .. }) => Some(VisibleControlsWindow {
            bounds: Bounds {
                origin: point(px(0.), px(0.)),
                size,
            },
            display_id: Some(platform_display_for_capture(&screen, cx)?.id()),
            kind: None,
            pin_to_output: true,
        }),
        _ => None,
    }
}

/// The controls' window for the visible capture under way, if one is.
#[cfg(target_os = "linux")]
fn visible_controls_window(height: f32, cx: &App) -> Option<VisibleControlsWindow> {
    let visible = cx.global::<AppWindows>().visible_capture.as_ref()?;
    let mut controls = controls_window_for(
        visible.desktop,
        &visible.place,
        visible.capture_scale,
        height,
        cx,
    )?;
    if visible.area
        && visible.place.screen() == &visible.display.id()
        && let Some(WindowKind::LayerShell(options)) = &mut controls.kind
    {
        // The crop uses output coordinates. A panel's exclusive zone must not shift the bar into it.
        options.exclusive_zone = Some(px(-1.));
    }
    Some(controls)
}

/// Where a display or area recording can keep the controls on screen, or
/// `None` where Cap has to hide while it records.
#[cfg(target_os = "linux")]
fn visible_capture_for(config: &StartConfig, wayland: bool, cx: &mut App) -> Option<VisibleCapture> {
    use crate::linux_controls_place::{Desktop, Rect, Request, controls_place};

    let area = match &config.target {
        ScreenCaptureTarget::Display { .. } => None,
        ScreenCaptureTarget::Area { bounds, .. } => Some(*bounds),
        _ => return None,
    };
    // Instant draws the camera where its bubble sits, so the bubble has to
    // leave the screen while it records. On Wayland an Instant start cannot
    // be taken back once the share is open, which a share of the controls'
    // display would need.
    if config.mode == RecordingMode::Instant
        && (wayland || config.camera.is_some() || config.camera_picture.is_some())
    {
        return None;
    }
    let Some((display, display_bounds)) = config
        .target
        .display()
        .and_then(|display| {
            let bounds = display.raw_handle().logical_bounds()?;
            Some((display, bounds))
        })
    else {
        tracing::info!("the recorded display has no bounds; Cap hides while it records");
        return None;
    };
    let desktop = if !wayland {
        Desktop::X11
    } else if crate::linux_controls_place::wayland_has_layer_shell() {
        Desktop::LayerShell
    } else {
        Desktop::Placed
    };
    tracing::info!(?desktop, "looking for a place for the controls outside the capture");
    let screens = capture_screens();
    // On Wayland every display has to be one Cap can name to the desktop.
    let outputs = if wayland {
        let Some(outputs) = output_map(cx) else {
            tracing::info!("a display has no matching Wayland output; Cap hides while it records");
            return None;
        };
        outputs
    } else {
        Vec::new()
    };
    // GNOME keeps the controls only on its primary display (see below).
    let main = cx.global::<AppWindows>().main;
    let capture_scale = main
        .update(cx, |_, window, _| {
            f64::from(crate::target_overlay::capture_scale_factor(window))
        })
        .unwrap_or(1.);
    let preferred = if desktop == Desktop::Placed {
        Some(scap_targets::Display::primary().id())
    } else {
        display_in_use(wayland, &outputs, cx)
    };
    let recorded = display.id();
    let Some(place) = controls_place(&Request {
        desktop,
        screens: &screens,
        recorded: &recorded,
        area: area.map(|bounds| {
            Rect::new(
                display_bounds.position().x() + bounds.position().x(),
                display_bounds.position().y() + bounds.position().y(),
                bounds.size().width(),
                bounds.size().height(),
            )
        }),
        preferred: preferred.as_ref(),
        // Capture coordinates are pixels on X11: the controls' size too.
        size: (
            f64::from(CONTROLS_WIDTH) * capture_scale,
            f64::from(CONTROLS_HEIGHT) * capture_scale,
        ),
        bottom_offset: CONTROLS_BOTTOM_OFFSET * capture_scale,
        gap: 16. * capture_scale,
        growth: f64::from(crate::controls_window::linux_settings_growth()) * capture_scale,
    }) else {
        tracing::info!(?desktop, ?preferred, "no place for the controls outside the capture; Cap hides while it records");
        return None;
    };
    let x11_recorded = if wayland {
        None
    } else {
        match linux_capture_bounds(&config.target) {
            Ok(bounds) => Some(bounds),
            Err(error) => {
                tracing::info!(%error, "no X11 capture bounds; Cap hides while it records");
                return None;
            }
        }
    };
    // GNOME puts a window that leaves full screen back on its primary
    // display, so only the primary display can hold the controls there.
    if desktop == Desktop::Placed && place.screen() != &scap_targets::Display::primary().id() {
        tracing::info!(?place, "GNOME keeps the controls on its primary display only; Cap hides while it records");
        return None;
    }
    // The window has to be one Cap can open where it decided.
    if controls_window_for(desktop, &place, capture_scale, CONTROLS_HEIGHT, cx).is_none() {
        tracing::info!(?desktop, ?place, "the controls' display has no matching output; Cap hides while it records");
        return None;
    }
    tracing::info!(?desktop, ?place, "recording with the controls on screen, outside the capture");
    Some(VisibleCapture {
        desktop,
        display,
        area: area.is_some(),
        place,
        x11_recorded,
        shared: None,
        hidden: Vec::new(),
        outputs,
        capture_scale,
        stop_generation: None,
        config: config.clone(),
    })
}

/// Cap's windows other than the main window (it goes away at every start)
/// and the controls: the bubble, the teleprompter, Settings, editors.
#[cfg(target_os = "linux")]
fn capture_neighbours(cx: &App) -> Vec<gpui::AnyWindowHandle> {
    let windows = cx.global::<AppWindows>();
    let main: gpui::AnyWindowHandle = windows.main.into();
    let controls: Option<gpui::AnyWindowHandle> = windows.controls.map(Into::into);
    cx.windows()
        .into_iter()
        .filter(|window| *window != main && Some(*window) != controls)
        .collect()
}

/// Cap's other windows (the bubble, the teleprompter, Settings, editors)
/// stay where the video cannot show them and are put away for the recording
/// anywhere else. X11 knows now; on Wayland
/// anything on Cap's chosen display goes now, and the share is checked again
/// before the recording is armed.
#[cfg(target_os = "linux")]
fn hide_capture_neighbours(cx: &mut App) {
    let Some(visible) = cx.global::<AppWindows>().visible_capture.as_ref() else {
        return;
    };
    let recorded = visible.display.id();
    let x11_recorded = visible.x11_recorded;
    let outputs = visible.outputs.clone();
    for window in capture_neighbours(cx) {
        let clear = match x11_recorded {
            Some(recorded) => window
                .update(cx, |_, window, _| x11_root_rect(window))
                .ok()
                .flatten()
                .is_some_and(|rect| {
                    crate::linux_controls_place::clear_of(
                        rect,
                        crate::linux_controls_place::Rect::new(
                            f64::from(recorded.x),
                            f64::from(recorded.y),
                            f64::from(recorded.width),
                            f64::from(recorded.height),
                        ),
                    )
                }),
            None => window_capture_displays(window, &outputs, cx)
                .is_some_and(|on| !on.is_empty() && !on.contains(&recorded)),
        };
        if !clear {
            put_away_for_capture(window, cx);
        }
    }
}

/// Hides a window for the rest of a visible capture.
#[cfg(target_os = "linux")]
fn put_away_for_capture(window: gpui::AnyWindowHandle, cx: &mut App) -> Option<CleanVisibility> {
    let wayland = cx
        .global::<AppWindows>()
        .visible_capture
        .as_ref()
        .is_some_and(|visible| visible.x11_recorded.is_none());
    // `None`: the window was already off screen; it stays as it is and is
    // not brought back afterwards. Wayland hands back the hide's receipt.
    let receipt = window
        .update(cx, |_, window, _| {
            let shown = if wayland {
                window.retained_visibility().unwrap_or(false)
            } else {
                x11_window_visible(window).unwrap_or(false)
            };
            if !shown {
                return Ok(None);
            }
            if wayland {
                let receipt = window.set_retained_visibility(false)?;
                let hidden: CleanVisibility = Box::pin(async move {
                    let (_, visible) = receipt.await??;
                    anyhow::ensure!(!visible, "The compositor did not hide a Cap window");
                    Ok(())
                });
                Ok(Some(Some(hidden)))
            } else {
                platform::set_x11_window_visible(window, false)?;
                Ok::<_, anyhow::Error>(Some(None))
            }
        })
        .ok()?;
    match receipt {
        Ok(None) => None,
        Ok(Some(receipt)) => {
            if let Some(visible) = cx.global_mut::<AppWindows>().visible_capture.as_mut()
                && !visible.hidden.contains(&window)
            {
                visible.hidden.push(window);
            }
            tracing::info!("a Cap window on the recorded display is hidden while it records");
            receipt
        }
        Err(error) => {
            tracing::warn!(%error, "could not hide a Cap window on the recorded display");
            None
        }
    }
}

/// Ends a visible capture: windows it put away come back.
#[cfg(target_os = "linux")]
fn end_visible_capture(cx: &mut App) {
    let Some(visible) = cx.global_mut::<AppWindows>().visible_capture.take() else {
        return;
    };
    let wayland = visible.x11_recorded.is_none();
    if let Some(generation) = visible.stop_generation
        && cx.global::<AppWindows>().clean_capture.is_none()
    {
        if wayland {
            let cleanup = crate::hotkeys::begin_wayland_stop_cleanup(cx);
            let cleanup = gpui_tokio::Tokio::spawn(cx, cleanup);
            cx.spawn(async move |cx| {
                let result = cleanup.await.map_err(|error| error.to_string()).and_then(|result| result);
                if let Err(error) = &result {
                    tracing::warn!(%error, "the extra Stop control was not cleaned up");
                }
                cx.update(|cx| crate::hotkeys::complete_clean_capture_stop(generation, cx));
            })
            .detach();
        } else {
            crate::hotkeys::release_clean_capture_stop(cx);
        }
    }
    for window in visible.hidden {
        let shown = window.update(cx, |_, window, cx| {
            if wayland {
                observe_visibility(window.set_retained_visibility(true)?, true, cx);
            } else {
                platform::set_x11_window_visible(window, true)?;
            }
            window.refresh();
            Ok::<_, anyhow::Error>(())
        });
        if let Err(error) = shown.and_then(|result| result) {
            tracing::warn!(%error, "could not bring back a Cap window after the recording");
        }
    }
    tracing::info!("recording UI restored after a recording with the controls on screen");
}

/// What a visible Wayland recording does before it is armed, once the portal
/// has said which display it shares.
#[cfg(target_os = "linux")]
pub(crate) enum VisibleArm {
    /// Nothing of Cap's is on the shared display.
    Ready,
    /// Ready once these windows are hidden.
    After(CleanVisibility),
    /// The controls are on the shared display: start again with Cap hidden.
    HideCap(StartConfig),
}

#[cfg(target_os = "linux")]
pub(crate) fn visible_capture_before_arm(cx: &mut App) -> VisibleArm {
    use crate::linux_controls_place::{Desktop, controls_clear_of_share, shared_screen};

    let Some(visible) = cx.global::<AppWindows>().visible_capture.as_ref() else {
        return VisibleArm::Ready;
    };
    if visible.x11_recorded.is_some() {
        return VisibleArm::Ready;
    }
    let share = cap_recording::sources::screen_capture::take_wayland_share_place();
    let screens = capture_screens();
    let shared = share.and_then(|share| shared_screen(&screens, share.position, share.size));
    let desktop = visible.desktop;
    let area = visible.area;
    let recorded = visible.display.id();
    let place = visible.place.clone();
    let config = visible.config.clone();
    let outputs = visible.outputs.clone();
    let controls_on = match desktop {
        Desktop::LayerShell | Desktop::X11 => Some(vec![place.screen().clone()]),
        Desktop::Placed => cx
            .global::<AppWindows>()
            .controls
            .and_then(|controls| window_capture_displays(controls.into(), &outputs, cx)),
    }
    .unwrap_or_default();
    tracing::info!(?share, ?shared, ?controls_on, "checking the screen share against Cap's controls");
    let Some(shared) = shared.filter(|shared| {
        controls_clear_of_share(&place, area, &recorded, Some(shared), &controls_on)
    }) else {
        tracing::warn!("Cap's controls are on the shared display; recording with Cap hidden instead");
        return VisibleArm::HideCap(config);
    };
    if let Some(visible) = cx.global_mut::<AppWindows>().visible_capture.as_mut() {
        visible.shared = Some(shared.clone());
    }
    let neighbours = capture_neighbours(cx);
    let hidden = cx
        .global::<AppWindows>()
        .visible_capture
        .as_ref()
        .map(|visible| visible.hidden.clone())
        .unwrap_or_default();
    let mut receipts = Vec::new();
    for window in neighbours {
        if hidden.contains(&window) {
            continue;
        }
        let clear = window_capture_displays(window, &outputs, cx)
            .is_some_and(|on| !on.is_empty() && !on.contains(&shared));
        if !clear && let Some(receipt) = put_away_for_capture(window, cx) {
            receipts.push(receipt);
        }
    }
    if receipts.is_empty() {
        return VisibleArm::Ready;
    }
    VisibleArm::After(Box::pin(async move {
        tokio::time::timeout(std::time::Duration::from_secs(3), async move {
            for receipt in receipts {
                receipt.await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }))
}

/// The config of the visible capture under way, to start again with Cap
/// hidden.
#[cfg(target_os = "linux")]
pub(crate) fn visible_capture_config(cx: &App) -> Option<StartConfig> {
    cx.global::<AppWindows>()
        .visible_capture
        .as_ref()
        .map(|visible| visible.config.clone())
}

/// A visible start that could not keep the controls out of the share runs
/// again the way Cap always records a display: hidden, with a Stop control.
#[cfg(target_os = "linux")]
pub(crate) fn start_with_cap_hidden(config: StartConfig, cx: &mut App) {
    let session = RecordingSession::global(cx);
    if session.read(cx).phase != Phase::Idle {
        return;
    }
    close_controls(&session, cx);
    end_visible_capture(cx);
    cx.global_mut::<AppWindows>().hide_next_capture = true;
    begin_recording(config, cx);
}

/// Where the recording controls stay on screen during a display or area
/// recording that keeps them out of the video. `None` when no such recording
/// runs: Cap is hidden for it, or the recording is of a window, the camera or
/// audio, where the controls open as on any platform.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct VisibleControls {
    pub desktop: crate::linux_controls_place::Desktop,
    /// The display the controls are on.
    pub display: scap_targets::DisplayId,
    /// The controls' window origin in global gpui points, where Cap placed
    /// it (X11, layer-shell). `None` on GNOME, which places it.
    pub origin: Option<(f64, f64)>,
}

#[cfg(target_os = "linux")]
#[allow(dead_code)] // For the drawing tools, which place themselves by the controls.
pub(crate) fn visible_controls(cx: &App) -> Option<VisibleControls> {
    use crate::linux_controls_place::Place;
    let visible = cx.try_global::<AppWindows>()?.visible_capture.as_ref()?;
    cx.global::<AppWindows>().controls?;
    Some(VisibleControls {
        desktop: visible.desktop,
        display: visible.place.screen().clone(),
        origin: match &visible.place {
            Place::At { origin, .. } => Some(crate::linux_controls_place::to_points(
                *origin,
                visible.capture_scale,
            )),
            Place::OnScreen { .. } => None,
        },
    })
}

/// A dragged bar could land on the recorded display or area, and nothing
/// would take it out of the video: during a visible capture the controls stay
/// where Cap put them.
#[cfg(target_os = "linux")]
pub(crate) fn controls_drag_locked(cx: &App) -> bool {
    cx.try_global::<AppWindows>()
        .is_some_and(|windows| windows.visible_capture.is_some())
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisibleCaptureWindowGate {
    Open,
    Wait,
    PauseAndWait,
}

#[cfg(any(target_os = "linux", test))]
fn visible_capture_window_gate(
    phase: Phase,
    pause_pending: bool,
    capture_stopped: bool,
) -> VisibleCaptureWindowGate {
    if phase == Phase::Starting || pause_pending {
        return VisibleCaptureWindowGate::Wait;
    }
    match phase {
        Phase::Recording { paused: false } => VisibleCaptureWindowGate::PauseAndWait,
        Phase::Recording { paused: true } => VisibleCaptureWindowGate::Open,
        Phase::Stopping if capture_stopped => VisibleCaptureWindowGate::Open,
        Phase::Starting | Phase::Stopping | Phase::Idle => VisibleCaptureWindowGate::Wait,
    }
}

/// While a visible Wayland capture records, a Cap window opening may land on
/// the recorded display: the recording pauses first, and the controls resume
/// it. True when a pause was asked for, so the window waits.
#[cfg(target_os = "linux")]
fn pause_visible_capture_for_window(cx: &mut App) -> bool {
    if !cx
        .try_global::<AppWindows>()
        .and_then(|windows| windows.visible_capture.as_ref())
        .is_some_and(|visible| visible.x11_recorded.is_none())
    {
        return false;
    }
    let session = RecordingSession::global(cx);
    let (phase, pause_pending, capture_stopped) = {
        let session = session.read(cx);
        (
            session.phase,
            session.pause_pending(),
            session.capture_stopped_for_editor(),
        )
    };
    match visible_capture_window_gate(phase, pause_pending, capture_stopped) {
        VisibleCaptureWindowGate::Open => false,
        VisibleCaptureWindowGate::Wait => true,
        VisibleCaptureWindowGate::PauseAndWait => {
            tracing::info!(
                "a Cap window was asked for during a recording; pausing first, it opens on the next press"
            );
            session.update(cx, |session, cx| session.toggle_pause(cx));
            true
        }
    }
}

/// GNOME can still move the controls (Super and drag), and a display can go
/// away under them: the moment they touch the shared display the recording
/// pauses.
#[cfg(target_os = "linux")]
fn watch_placed_controls(
    handle: WindowHandle<ControlsWindow>,
    output: Option<gpui::DisplayId>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        // GNOME at times opens a full-screen window on the output in use, as
        // with the pickers: ask again for its own output until it is there,
        // then leave full screen.
        let mut pinned = false;
        for attempt in 0..40 {
            let on_output = handle
                .update(cx, |_, window, _| {
                    let on_output = window.entered_displays().is_some_and(|entered| {
                        entered.len() == 1 && output.is_some_and(|output| entered.contains(&output))
                    });
                    if !on_output && attempt % 3 == 2 && window.fullscreen_on_preferred_output() {
                        tracing::info!("the controls moved to their own output");
                    }
                    on_output
                })
                .unwrap_or(false);
            if on_output {
                pinned = true;
                break;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
        }
        tracing::info!(pinned, "controls placed for a visible capture");
        handle
            .update(cx, |_, window, _| {
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
            })
            .ok();
        // Leaving full screen hands the window the display's size: back to
        // the controls' own, as a pin on GNOME resizes itself.
        for wait in [250, 600] {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(wait))
                .await;
            handle
                .update(cx, |_, window, _| {
                    window.resize(size(px(CONTROLS_WIDTH), px(CONTROLS_HEIGHT)));
                })
                .ok();
        }
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let keep_watching = cx.update(|cx| {
                if cx.global::<AppWindows>().controls != Some(handle) {
                    return false;
                }
                let Some((watched, outputs)) =
                    cx.global::<AppWindows>().visible_capture.as_ref().map(|visible| {
                        (
                            visible.shared.clone().unwrap_or_else(|| visible.display.id()),
                            visible.outputs.clone(),
                        )
                    })
                else {
                    return false;
                };
                let on = window_capture_displays(handle.into(), &outputs, cx);
                let session = RecordingSession::global(cx);
                if on.is_some_and(|on| on.contains(&watched))
                    && session.read(cx).phase == (Phase::Recording { paused: false })
                {
                    tracing::warn!("the controls moved onto the recorded display; pausing");
                    session.update(cx, |session, cx| session.toggle_pause(cx));
                }
                true
            });
            if !keep_watching {
                return;
            }
        }
    })
    .detach();
}

/// A start is waiting for the last visible recording's Stop control to be
/// released (see [`begin_recording`]).
#[cfg(target_os = "linux")]
static STOP_RELEASE_WAIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterStopRelease {
    Wait,
    Start,
    /// A recording or another start got there first.
    Leave,
    GiveUp,
}

/// What a start waiting for the last Stop control does on each check.
#[cfg(any(target_os = "linux", test))]
fn after_stop_release(stop_reserved: bool, capture_busy: bool) -> AfterStopRelease {
    if capture_busy {
        AfterStopRelease::Leave
    } else if stop_reserved {
        AfterStopRelease::Wait
    } else {
        AfterStopRelease::Start
    }
}

/// A recording is starting or running, or a capture flow holds Cap's windows.
#[cfg(target_os = "linux")]
pub(crate) fn capture_busy(cx: &App) -> bool {
    let windows = cx.global::<AppWindows>();
    RecordingSession::global(cx).read(cx).phase != Phase::Idle
        || windows.clean_capture.is_some()
        || windows.visible_capture.is_some()
}

/// The whole start flow: bar up (in its Starting state), main window hidden,
/// engine started with the bar excluded from capture.
pub fn begin_recording(mut config: StartConfig, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if crate::screenshot::CAPTURE_VISIBILITY.try_read().is_err() {
        return;
    }
    let session = RecordingSession::global(cx);
    if session.read(cx).phase != Phase::Idle {
        return;
    }
    if session.read(cx).editor_recording_target().is_some() {
        config.mode = RecordingMode::Studio;
    }
    #[cfg(target_os = "linux")]
    {
        // The extra Stop control of a recording that kept its controls on
        // screen is cleaned up after it ends; the next start waits for that.
        if cx.global::<AppWindows>().clean_capture.is_none()
            && cx.global::<AppWindows>().visible_capture.is_none()
            && crate::hotkeys::wayland_stop_reserved(cx)
        {
            // One press waits; more presses while it waits change nothing.
            if STOP_RELEASE_WAIT.swap(true, std::sync::atomic::Ordering::AcqRel) {
                return;
            }
            cx.spawn(async move |cx| {
                let mut outcome = AfterStopRelease::GiveUp;
                for _ in 0..60 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(50))
                        .await;
                    outcome = cx.update(|cx| {
                        after_stop_release(
                            crate::hotkeys::wayland_stop_reserved(cx),
                            capture_busy(cx),
                        )
                    });
                    if outcome != AfterStopRelease::Wait {
                        break;
                    }
                }
                cx.update(|cx| {
                    STOP_RELEASE_WAIT.store(false, std::sync::atomic::Ordering::Release);
                    match outcome {
                        AfterStopRelease::Start => begin_recording(config, cx),
                        // Something else started meanwhile: this press is spent.
                        AfterStopRelease::Leave => {}
                        AfterStopRelease::Wait | AfterStopRelease::GiveUp => {
                            report_clean_capture_error(
                                anyhow::anyhow!(tr::dialog::capture::cleanup_incomplete(
                                    "the last recording's Stop control is still being released"
                                )),
                                cx,
                            )
                        }
                    }
                });
            })
            .detach();
            return;
        }
        if let Some(lease) = cx.global::<AppWindows>().clean_capture.as_ref() {
            if let Some(error) = lease.restoration_error.clone() {
                session.update(cx, |session, cx| {
                    session.error = Some(tr::dialog::capture::cleanup_incomplete(error));
                    cx.notify();
                });
            }
            return;
        }
        let wayland = cap_recording::screenshot::uses_wayland_portal();
        let hide_cap = std::mem::take(&mut cx.global_mut::<AppWindows>().hide_next_capture);
        if !hide_cap
            && cx.global::<AppWindows>().controls.is_none()
            && let Some(visible) = visible_capture_for(&config, wayland, cx)
        {
            if let Err(error) = refresh_linux_instant_camera(&mut config, cx) {
                report_clean_capture_error(error, cx);
                return;
            }
            cx.global_mut::<AppWindows>().visible_capture = Some(visible);
            // The Stop control a hidden recording would have stays, as one
            // more way to stop: Ctrl+Shift+F9 on X11, the tray Stop icon on
            // Wayland where a hidden recording would use it. Start does not
            // wait for it.
            let generation = cx
                .global::<AppWindows>()
                .clean_capture_generation
                .wrapping_add(1);
            cx.global_mut::<AppWindows>().clean_capture_generation = generation;
            let reserved = if wayland {
                crate::hotkeys::reserve_visible_wayland_stop(generation, cx)
            } else {
                crate::hotkeys::reserve_clean_capture_stop(generation, false, cx)
            };
            match reserved {
                Ok(()) => {
                    if let Some(visible) = cx.global_mut::<AppWindows>().visible_capture.as_mut() {
                        visible.stop_generation = Some(generation);
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "no Stop shortcut or tray is reserved; the controls' Stop stops the recording");
                }
            }
            hide_capture_neighbours(cx);
            begin_recording_after_preflight(config, cx);
            if session.read(cx).phase == Phase::Idle {
                end_visible_capture(cx);
            }
            return;
        }
        if clean_capture_supported(
            config.mode,
            &config.target,
            config.camera.is_some() || config.camera_picture.is_some(),
            wayland,
        ) {
            if let Err(error) = prepare_clean_capture(config, cx) {
                report_clean_capture_error(error, cx);
            }
            return;
        }
        if let Err(error) = refresh_linux_instant_camera(&mut config, cx) {
            report_clean_capture_error(error, cx);
            return;
        }
    }
    begin_recording_after_preflight(config, cx);
}

fn begin_recording_after_preflight(config: StartConfig, cx: &mut App) {
    let session = RecordingSession::global(cx);
    if session.read(cx).phase != Phase::Idle {
        return;
    }
    keep_arranged_windows(cx);

    // `start_recording`'s first act (`src-tauri/src/recording.rs:1492-1494`):
    // an armed editor recording target forces Studio, whatever mode the main
    // window is in -- the finished capture has to append as an editable clip.
    let mut config = config;
    let editor_target = session.read(cx).editor_recording_target();
    if editor_target.is_some() {
        config.mode = RecordingMode::Studio;
    }
    // `recording.rs:1775-1780`: the target editor gets content protection for
    // the recording's duration (it is hidden-for-picker already, but a dock
    // click can bring it back mid-capture, and a protected window stays out of
    // the frame when it does). The Tauri arm also `minimize()`s it; here the
    // picker's hide already took it off screen, and the finish path's reveal
    // is the same un-hiding either way.
    if let Some(editor_path) = &editor_target {
        set_editor_content_protection(editor_path, true, cx);
    }

    let mut excluded: Vec<scap_targets::WindowId> = config.excluded_windows.clone();
    excluded.extend(open_controls(&config, session.clone(), cx));
    // Focus marks the window it records with a ring for the whole recording.
    if let ScreenCaptureTarget::Window { id } = &config.target
        && crate::store::GeneralSettings::load().window_capture_style
            == crate::store::WindowCaptureStyle::FocusedWindow
    {
        excluded.extend(crate::focus_border::open(id, cx));
    }
    // The camera bubble is excluded from studio captures (the camera is its own
    // track, composited in the editor) but *included* in instant captures --
    // `filter_for_instant_mode` in the Tauri app strips the camera exclusion
    // there because instant has no compositing step.
    if config.mode == RecordingMode::Studio
        && let Some(number) = camera_window_number(cx)
        && let Ok(id) = number.to_string().parse()
    {
        excluded.push(id);
    }
    // `recording.rs:1897-1904` adds a `teleprompter_exclusion` to every active
    // recording, in both modes -- the script is for the presenter, never for
    // the audience. The window number is the exclusion; the content protection
    // below is the second half, for captures that are not ours.
    if let Some(number) = teleprompter_window_number(cx)
        && let Ok(id) = number.to_string().parse()
    {
        tracing::info!(number, "excluding the teleprompter window from the capture");
        excluded.push(id);
    }
    set_teleprompter_content_protection(true, cx);

    for id in overlay_window_ids(cx) {
        if !excluded.contains(&id) {
            excluded.push(id);
        }
    }
    let recording_area = retain_recording_area(&config.target, cx);
    cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
    cx.global_mut::<AppWindows>().editor_hidden_for_picker = None;

    // The user-configurable half. `resolve_excluded_window_ids` (in
    // `recording::start`) walks `CGWindowList` for *other* processes' windows;
    // our own carry no native title for it to match, so they are resolved from
    // the canonical-title table here -- `append_matching_webview_window_ids`
    // (`recording.rs:1905-1910`). The hard number-gates above are the same
    // defaults spelled out twice on purpose: they hold even if the user has
    // emptied the rule list.
    let rules = own_window_exclusion_rules(
        crate::store::GeneralSettings::load().excluded_windows,
        config.mode,
    );
    let own = own_windows(cx);
    append_own_excluded_window_ids(&mut excluded, &own, &rules);
    // `crate::windows::apply_content_protection(&app, true)` at
    // `recording.rs:1773`, camera at `:1617-1624`. The second half of the same
    // job: an excluded id keeps a window out of *our* capture, the sharing type
    // keeps it out of everyone else's.
    let camera_hidden = camera_content_protected(config.mode);
    let protected = content_protection_targets(&rules);
    apply_content_protection(
        own,
        move |kind| match kind {
            OwnWindow::Camera => camera_hidden,
            OwnWindow::TargetSelect => true,
            kind => protected.contains(&kind),
        },
        cx,
    );

    let bar_open = cx.global::<AppWindows>().controls.is_some();
    #[cfg(target_os = "linux")]
    let bar_open = bar_open || floating::active(cx);
    session.update(cx, |session, cx| {
        session.set_controls_open(bar_open, cx);
    });
    // `general_settings.main_window_recording_start_behaviour.perform(&window)`
    // at `recording.rs:1766-1771`, whose default (`Close`) is `window.hide()`
    // on macOS: the main window goes away at every recording start, whatever
    // else happened. Gating this on the bar having opened left the window in
    // the frame on any start that never got a bar.
    put_main_window_away_for_recording(cx);

    let config = StartConfig {
        excluded_windows: excluded,
        ..config
    };
    #[cfg(target_os = "linux")]
    let outline_target = config.target.clone();
    session.update(cx, |session, cx| session.start(config, cx));
    // Linux keeps no picker overlay up (it would be in the recording): the
    // outline is a ring of its own, outside the area.
    #[cfg(target_os = "linux")]
    if recording_area.is_none() && session.read(cx).phase != Phase::Idle {
        crate::target_overlay::recording_outline::open(&outline_target, &session, cx);
    }
    if let Some(handle) = recording_area {
        if session.read(cx).phase == Phase::Idle {
            close_target_overlays(cx);
        } else {
            make_recording_area_passive(handle, cx);
        }
    }
}

/// Open the camera preview bubble (idempotent). Placement is the Tauri
/// decision (`windows.rs:2278-2345`): the persisted position from the shared
/// store's `cameraWindowPosition` keys when it is still on the preferred
/// monitor -- the main window's, falling back to the cursor's, like
/// `CursorMonitorInfo::from_window(main)` over there -- else the default
/// bottom-right slot (see `camera_window::opening_position`).
pub fn open_camera_window(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if clean_capture_active(cx) {
        return;
    }
    if cx.global::<AppWindows>().camera.is_some() {
        return;
    }

    let state = crate::store::load().camera_window.unwrap_or_default();
    let (width, height) = camera_window::opening_window_size(&state, cx);

    let main = cx.global::<AppWindows>().main;
    let main_geometry = main
        .update(cx, |_, window, _| {
            (
                window.bounds(),
                crate::target_overlay::capture_scale_factor(window),
            )
        })
        .ok();
    let capture_scale = main_geometry.map_or(1., |(_, scale)| f64::from(scale));
    let display = main_geometry
        .and_then(|(bounds, _)| {
            camera_window::display_for_point(
                f64::from(f32::from(bounds.origin.x + bounds.size.width / 2.)),
                f64::from(f32::from(bounds.origin.y + bounds.size.height / 2.)),
                capture_scale,
            )
        })
        .or_else(scap_targets::Display::get_containing_cursor)
        .unwrap_or_else(scap_targets::Display::primary);
    let (x, y) = camera_window::opening_position(&display, (width, height), capture_scale);
    let display_id = gpui_display_id(Some(&display), cx);

    let inline = camera_preview_is_inline(cx);
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(x), px(y)),
                size: size(px(width), px(height)),
            })),
            display_id,
            #[cfg(not(target_os = "linux"))]
            titlebar: None,
            #[cfg(target_os = "linux")]
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Cap Camera".into()),
                ..Default::default()
            }),
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            #[cfg(target_os = "linux")]
            window_decorations: Some(gpui::WindowDecorations::Client),
            // Non-activating panel, same as the bar: the bubble is clickable
            // without stealing focus from what is being recorded.
            #[cfg(not(target_os = "linux"))]
            kind: WindowKind::PopUp,
            #[cfg(target_os = "linux")]
            kind: if cap_recording::screenshot::uses_wayland_portal() {
                WindowKind::Floating
            } else {
                WindowKind::PopUp
            },
            focus: false,
            show: !inline,
            is_resizable: false,
            is_minimizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| CameraWindow::new(window, cx)),
    );

    match handle {
        Ok(handle) => {
            cx.global_mut::<AppWindows>().camera = Some(handle);
            let native = handle
                .update(cx, |_, window, _| {
                    platform::apply_panel_behavior(
                        window,
                        platform::PanelBehavior {
                            // `set_level(max_level)` in windows.rs -- the same
                            // `CGWindowLevelForKey(10)` the bar uses.
                            level: platform::recording_controls_level(),
                            join_all_spaces: true,
                            // `.shadow(false)` in the Tauri builder; the shape
                            // container draws its own look.
                            shadow: false,
                        },
                    );
                    #[cfg(not(target_os = "macos"))]
                    if !inline {
                        platform::show_window_without_focus(window);
                    }
                    platform::native_window(window)
                })
                .ok()
                .flatten();
            remove_popup_window_chrome(native, cx);
            #[cfg(target_os = "macos")]
            update_camera_presentation(!inline, cx);
            #[cfg(not(target_os = "macos"))]
            sync_camera_presentation(cx);
            sync_opened_camera_with_picker(cx);
            refresh_target_overlays(cx);
            #[cfg(target_os = "macos")]
            cx.spawn(async move |cx| raise_camera_above_overlays(cx))
                .detach();
        }
        Err(error) => tracing::error!("camera window failed to open: {error:#}"),
    }
}

pub fn close_camera_window(cx: &mut App) {
    cx.global_mut::<AppWindows>().camera_preview_hidden = false;
    if let Some(handle) = cx.global_mut::<AppWindows>().camera.take() {
        #[cfg(not(target_os = "macos"))]
        if let Some(previous) = handle
            .update(cx, |view, _, cx| view.preview_image(cx))
            .ok()
            .flatten()
        {
            evict_overlay_camera_image(previous, cx);
        }
        let park = &mut cx.global_mut::<AppWindows>().camera_park;
        park.invalidate_pending();
        park.original = None;
        park.last_window = None;
        park.last_area = None;
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
        refresh_target_overlays(cx);
    }
}

/// Camera Only shows the preview inside its overlay; Audio Only records no
/// camera, so the floating preview steps aside for both.
fn camera_preview_is_inline(cx: &App) -> bool {
    matches!(
        TargetSelect::global(cx).read(cx).mode,
        Some(TargetType::CameraOnly | TargetType::AudioOnly)
    )
}

pub fn camera_preview_entity(cx: &mut App) -> Option<Entity<CameraWindow>> {
    cx.global::<AppWindows>()
        .camera?
        .update(cx, |_, _, cx| cx.entity())
        .ok()
}

fn sync_camera_presentation(cx: &mut App) {
    update_camera_presentation(false, cx);
}

fn update_camera_presentation(force: bool, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if cx.global::<AppWindows>().clean_capture.is_some() {
        return;
    }
    let Some(handle) = cx.global::<AppWindows>().camera else {
        return;
    };
    let inline = camera_preview_is_inline(cx);
    let changed = handle
        .update(cx, |view, window, cx| {
            let changed = view.is_inline() != inline;
            view.set_inline(inline, window, cx);
            changed
        })
        .unwrap_or(false);
    if !changed && !force {
        return;
    }
    cx.spawn(async move |cx| {
        #[cfg(not(target_os = "linux"))]
        let native = cx.update(|cx| {
            if cx.global::<AppWindows>().camera != Some(handle)
                || camera_preview_is_inline(cx) != inline
            {
                return None;
            }
            handle
                .update(cx, |_, window, _| {
                    #[cfg(target_os = "windows")]
                    if !inline {
                        platform::show_window_without_focus(window);
                        return None;
                    }
                    platform::native_window(window)
                })
                .ok()
                .flatten()
        });
        #[cfg(not(target_os = "linux"))]
        if let Some(native) = native {
            if inline {
                platform::hide_native(&native);
            } else {
                platform::order_front_native(&native);
            }
        }
        #[cfg(target_os = "linux")]
        cx.update(|cx| {
            if cx.global::<AppWindows>().camera != Some(handle)
                || camera_preview_is_inline(cx) != inline
                || cx.global::<AppWindows>().clean_capture.is_some()
            {
                return;
            }
            let result = handle.update(cx, |_, window, _| {
                if cap_recording::screenshot::uses_wayland_portal() {
                    window.set_retained_visibility(!inline).map(|_| ())
                } else {
                    platform::set_x11_window_visible(window, !inline)
                }
            });
            if let Err(error) = result.and_then(|result| result) {
                tracing::warn!(%error, "could not update camera picker visibility");
            }
        });
    })
    .detach();
}

const CAMERA_PARK_PADDING: f32 = 16.;

struct CameraFrame {
    native: CameraNativeFrame,
    snapshot: CameraSnapshot,
    visible: bool,
}

enum CameraNativeFrame {
    #[cfg(target_os = "macos")]
    Mac {
        native: platform::NativeWindow,
        frame: (f64, f64, f64, f64),
    },
    #[cfg(target_os = "windows")]
    Windows(platform::NativeWindow),
    #[cfg(target_os = "linux")]
    X11 { window_id: u32, scale: f64 },
}

#[cfg(target_os = "macos")]
fn camera_native_frame(window: &gpui::Window) -> Option<(CameraNativeFrame, AreaRect)> {
    let native = platform::native_window(window)?;
    let frame = platform::window_frame(&native);
    let origin = window.bounds().origin;
    Some((
        CameraNativeFrame::Mac { native, frame },
        AreaRect {
            x: f32::from(origin.x),
            y: f32::from(origin.y),
            width: frame.2 as f32,
            height: frame.3 as f32,
        },
    ))
}

#[cfg(target_os = "windows")]
fn camera_native_frame(window: &gpui::Window) -> Option<(CameraNativeFrame, AreaRect)> {
    let native = platform::native_window(window)?;
    let (x, y, width, height) = platform::window_logical_frame(&native);
    Some((
        CameraNativeFrame::Windows(native),
        AreaRect {
            x: x as f32,
            y: y as f32,
            width: width as f32,
            height: height as f32,
        },
    ))
}

#[cfg(target_os = "linux")]
fn camera_native_frame(window: &gpui::Window) -> Option<(CameraNativeFrame, AreaRect)> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let window_id = match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok()?,
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => return None,
    };
    let bounds = window.bounds();
    Some((
        CameraNativeFrame::X11 {
            window_id,
            scale: f64::from(window.scale_factor()),
        },
        AreaRect {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        },
    ))
}

fn camera_frame(cx: &mut App) -> Option<CameraFrame> {
    let handle = cx.global::<AppWindows>().camera?;
    handle
        .update(cx, |view, window, _| {
            let (native, bounds) = camera_native_frame(window)?;
            Some(CameraFrame {
                native,
                visible: platform::window_is_visible(window),
                snapshot: CameraSnapshot {
                    handle,
                    bounds,
                    picker_size: view.picker_size(),
                },
            })
        })
        .ok()
        .flatten()
        .filter(|camera| camera.snapshot.bounds.width > 0. && camera.snapshot.bounds.height > 0.)
}

pub(crate) fn studio_camera_snapshot(
    target: &ScreenCaptureTarget,
    cx: &mut App,
) -> Option<crate::recording::StudioCameraSnapshot> {
    let handle = cx.global::<AppWindows>().camera?;
    handle
        .update(cx, |view, window, _| view.studio_snapshot(window, target))
        .ok()
}

/// Keep the camera bubble above the picker overlays. Not filtered on
/// `window_is_visible` off macOS: Windows' camera is shown asynchronously and
/// X11 has no visibility probe, and neither raise path shows a hidden window.
/// Lift the camera preview back over the picker overlays. The raise runs
/// outside any gpui update: ordering a window front calls straight back into
/// gpui, which drops those callbacks while the app is borrowed.
pub(crate) fn raise_camera_above_overlays(cx: &mut gpui::AsyncApp) {
    let Some((camera, level)) = cx.update(|cx| Some((camera_to_raise(cx)?, camera_level(cx))))
    else {
        return;
    };
    if let Err(error) = camera.raise(level) {
        tracing::warn!(%error, "could not raise the camera above the target picker");
    }
}

/// While a picker is up the overlays sit above the menu bar, so the camera
/// bubble goes one level above them; otherwise it keeps the recording
/// controls' level.
fn camera_level(cx: &App) -> isize {
    let picking = TargetSelect::global(cx).read(cx).mode.is_some()
        && !cx.global::<AppWindows>().overlays.is_empty();
    if picking {
        picker_level(cx) + 1
    } else {
        platform::recording_controls_level()
    }
}

/// Picking ended: drop the camera bubble from above the picker back to the
/// level it has everywhere else, so it never stays over the menu bar.
fn settle_camera_level(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let Some(handle) = cx.global::<AppWindows>().camera else {
            return;
        };
        cx.spawn(async move |cx| {
            let native = cx.update(|cx| {
                if cx.global::<AppWindows>().camera != Some(handle) {
                    return None;
                }
                let level = camera_level(cx);
                handle
                    .update(cx, |_, window, _| platform::native_window(window))
                    .ok()
                    .flatten()
                    .map(|native| (native, level))
            });
            if let Some((native, level)) = native {
                platform::set_panel_level(&native, level);
            }
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

fn camera_to_raise(cx: &mut App) -> Option<CameraFrame> {
    if camera_preview_is_inline(cx) {
        return None;
    }
    #[cfg(target_os = "linux")]
    if clean_capture_active(cx) {
        return None;
    }
    let camera = camera_frame(cx)?;
    #[cfg(target_os = "macos")]
    if !camera.visible {
        return None;
    }
    Some(camera)
}

fn camera_snapshot(cx: &mut App) -> Option<CameraSnapshot> {
    let mut snapshot = camera_frame(cx)?.snapshot;
    if let Some(pending) = cx.global::<AppWindows>().camera_park.pending
        && pending.camera == snapshot.handle
    {
        snapshot.bounds = pending.bounds;
        if let CameraSizeOverride::Set(picker_size) = pending.size_override {
            snapshot.picker_size = picker_size;
        }
    }
    Some(snapshot)
}

impl CameraFrame {
    fn raise(&self, level: isize) -> anyhow::Result<()> {
        #[cfg(target_os = "linux")]
        let _ = level;
        match &self.native {
            #[cfg(target_os = "macos")]
            CameraNativeFrame::Mac { native, .. } => platform::raise_panel_native(native, level),
            #[cfg(target_os = "windows")]
            CameraNativeFrame::Windows(native) => platform::raise_panel_native(native, level),
            #[cfg(target_os = "linux")]
            CameraNativeFrame::X11 { window_id, .. } => {
                use x11rb::connection::Connection as _;
                use x11rb::protocol::xproto::{
                    ConfigureWindowAux, ConnectionExt as _, MapState, StackMode,
                };

                let (connection, _) = x11rb::connect(None)?;
                if connection
                    .get_window_attributes(*window_id)?
                    .reply()?
                    .map_state
                    == MapState::VIEWABLE
                {
                    connection
                        .configure_window(
                            *window_id,
                            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                        )?
                        .check()?;
                    connection.flush()?;
                }
            }
        }
        Ok(())
    }

    fn apply(self, bounds: AreaRect) -> anyhow::Result<()> {
        match self.native {
            #[cfg(target_os = "macos")]
            CameraNativeFrame::Mac { native, frame } => {
                let dx = f64::from(bounds.x - self.snapshot.bounds.x);
                let dy = f64::from(bounds.y - self.snapshot.bounds.y);
                platform::set_window_frame(
                    &native,
                    frame.0 + dx,
                    frame.1 + frame.3 - dy - f64::from(bounds.height),
                    f64::from(bounds.width),
                    f64::from(bounds.height),
                );
                if self.visible {
                    platform::order_front_native(&native);
                }
            }
            #[cfg(target_os = "windows")]
            CameraNativeFrame::Windows(native) => {
                platform::set_window_logical_frame(
                    &native,
                    f64::from(bounds.x),
                    f64::from(bounds.y),
                    f64::from(bounds.width),
                    f64::from(bounds.height),
                );
                if self.visible {
                    platform::order_front_native(&native);
                }
            }
            #[cfg(target_os = "linux")]
            CameraNativeFrame::X11 { window_id, scale } => {
                use x11rb::connection::Connection as _;
                use x11rb::protocol::xproto::{
                    ConfigureWindowAux, ConnectionExt as _, MapState, StackMode,
                };

                let (connection, _) = x11rb::connect(None)?;
                let mut changes = ConfigureWindowAux::new()
                    .x((f64::from(bounds.x) * scale).round() as i32)
                    .y((f64::from(bounds.y) * scale).round() as i32)
                    .width((f64::from(bounds.width) * scale).round().max(1.) as u32)
                    .height((f64::from(bounds.height) * scale).round().max(1.) as u32);
                if connection
                    .get_window_attributes(window_id)?
                    .reply()?
                    .map_state
                    == MapState::VIEWABLE
                {
                    changes = changes.stack_mode(StackMode::ABOVE);
                }
                connection.configure_window(window_id, &changes)?.check()?;
                connection.flush()?;
            }
        }
        Ok(())
    }
}

fn queue_camera_placement(placement: CameraPlacement, cx: &mut App) {
    let park = &mut cx.global_mut::<AppWindows>().camera_park;
    park.invalidate_pending();
    park.pending = Some(placement);
    let generation = park.generation;
    cx.spawn(async move |cx| {
        let camera = cx.update(|cx| {
            let windows = cx.global::<AppWindows>();
            if windows.camera_park.generation != generation
                || windows.camera != Some(placement.camera)
            {
                return None;
            }
            let Some(frame) = camera_frame(cx) else {
                let park = &mut cx.global_mut::<AppWindows>().camera_park;
                park.invalidate_pending();
                park.last_window = None;
                park.last_area = None;
                return None;
            };
            placement
                .camera
                .update(cx, |view, window, cx| {
                    view.invalidate_pending_resize();
                    if let CameraSizeOverride::Set(picker_size) = placement.size_override {
                        view.set_picker_size(picker_size, window, cx);
                    }
                })
                .ok()?;
            cx.global_mut::<AppWindows>().camera_park.pending = None;
            Some(frame)
        });
        // Native setters re-enter GPUI; no App or camera entity borrow may survive this call.
        if let Some(camera) = camera
            && let Err(error) = camera.apply(placement.bounds)
        {
            tracing::warn!(%error, "could not move the camera preview into the capture target");
            cx.update(|cx| {
                let park = &mut cx.global_mut::<AppWindows>().camera_park;
                if park.generation == generation {
                    park.last_window = None;
                    park.last_area = None;
                }
            });
        }
    })
    .detach();
}

fn arm_camera_park(mode: TargetType, cx: &mut App) {
    if cx.global::<AppWindows>().camera_park.mode == Some(mode) {
        return;
    }
    let original = (mode == TargetType::Window)
        .then(|| camera_snapshot(cx))
        .flatten();
    let park = &mut cx.global_mut::<AppWindows>().camera_park;
    let pending = park.pending;
    park.invalidate_pending();
    park.reset_selection();
    park.mode = Some(mode);
    park.original = original;
    if let Some(pending) = pending {
        queue_camera_placement(pending, cx);
    }
}

fn sync_opened_camera_with_picker(cx: &mut App) {
    let select = TargetSelect::global(cx);
    match select.read(cx).mode {
        Some(TargetType::Window) => {
            let target = select.read(cx).active_window().cloned();
            sync_camera_park(target, cx);
        }
        Some(TargetType::Area) => {
            if let Some((display, crop)) = cx.global::<AppWindows>().camera_park.area_target.clone()
            {
                sync_camera_area(display, Some(crop), cx);
            }
        }
        _ => {}
    }
}

pub fn camera_picker_epoch(cx: &App) -> u64 {
    cx.global::<AppWindows>().camera_park.epoch
}

pub fn sync_camera_park(active: Option<HoveredWindow>, cx: &mut App) {
    if !cx.has_global::<AppWindows>()
        || TargetSelect::global(cx).read(cx).mode != Some(TargetType::Window)
    {
        return;
    }
    let Some(target) = active else {
        cx.global_mut::<AppWindows>().camera_park.last_window = None;
        return;
    };
    let park = &cx.global::<AppWindows>().camera_park;
    if park.released || park.last_window.as_ref() == Some(&target.id) {
        return;
    }
    if park_camera_in_window(&target, cx) {
        cx.global_mut::<AppWindows>().camera_park.last_window = Some(target.id);
    }
}

fn camera_park_position(
    display_origin: (f32, f32),
    window: AreaRect,
    camera: (f32, f32),
) -> Option<(f32, f32)> {
    let (camera_width, camera_height) = camera;
    if camera_width + CAMERA_PARK_PADDING * 2. > window.width
        || camera_height + CAMERA_PARK_PADDING * 2. > window.height
    {
        return None;
    }
    let absolute_x = window.x + display_origin.0;
    let absolute_y = window.y + display_origin.1;
    Some((
        (absolute_x + window.width - camera_width - CAMERA_PARK_PADDING + 0.5).floor(),
        (absolute_y + window.height - camera_height - CAMERA_PARK_PADDING + 0.5).floor(),
    ))
}

fn park_camera_in_window(target: &HoveredWindow, cx: &mut App) -> bool {
    let Some(display) = scap_targets::Display::from_id(&target.display_id) else {
        return false;
    };
    let Some(display_bounds) = display.raw_handle().logical_bounds() else {
        return false;
    };
    let Some(camera) = camera_snapshot(cx) else {
        return false;
    };

    let display_origin = (
        display_bounds.position().x() as f32,
        display_bounds.position().y() as f32,
    );
    let Some((x, y)) = camera_park_position(
        display_origin,
        target.bounds,
        (camera.bounds.width, camera.bounds.height),
    ) else {
        return false;
    };

    let park = &mut cx.global_mut::<AppWindows>().camera_park;
    if park
        .original
        .is_none_or(|original| original.handle != camera.handle)
    {
        park.original = Some(camera);
    }
    queue_camera_placement(
        CameraPlacement {
            camera: camera.handle,
            bounds: AreaRect {
                x,
                y,
                ..camera.bounds
            },
            size_override: CameraSizeOverride::Preserve,
        },
        cx,
    );
    true
}

/// The picker moved the picked window from `before` to `after` (Focus
/// centring it, or the size menu): a camera bubble sitting on the window goes
/// with it, keeping its place relative to the window's bottom-right corner,
/// where a park puts it, and staying inside the window.
pub fn carry_camera_with_window(before: &HoveredWindow, after: &HoveredWindow, cx: &mut App) {
    let origin = |display: &DisplayId| {
        let bounds = scap_targets::Display::from_id(display)?
            .raw_handle()
            .logical_bounds()?;
        Some((bounds.position().x() as f32, bounds.position().y() as f32))
    };
    let (Some(from), Some(to)) = (origin(&before.display_id), origin(&after.display_id)) else {
        return;
    };
    let Some(camera) = camera_snapshot(cx) else {
        return;
    };
    let old = AreaRect {
        x: before.bounds.x + from.0,
        y: before.bounds.y + from.1,
        ..before.bounds
    };
    let new = AreaRect {
        x: after.bounds.x + to.0,
        y: after.bounds.y + to.1,
        ..after.bounds
    };
    let bubble = camera.bounds;
    let centre = (bubble.x + bubble.width / 2., bubble.y + bubble.height / 2.);
    let on_window = centre.0 >= old.x
        && centre.0 <= old.x + old.width
        && centre.1 >= old.y
        && centre.1 <= old.y + old.height;
    if !on_window || old == new {
        return;
    }
    let right_gap = old.x + old.width - (bubble.x + bubble.width);
    let bottom_gap = old.y + old.height - (bubble.y + bubble.height);
    let (min_x, min_y) = (new.x + CAMERA_PARK_PADDING, new.y + CAMERA_PARK_PADDING);
    let max_x = (new.x + new.width - bubble.width - CAMERA_PARK_PADDING).max(min_x);
    let max_y = (new.y + new.height - bubble.height - CAMERA_PARK_PADDING).max(min_y);
    let x = (new.x + new.width - bubble.width - right_gap).clamp(min_x, max_x);
    let y = (new.y + new.height - bubble.height - bottom_gap).clamp(min_y, max_y);
    cx.global_mut::<AppWindows>().camera_park.last_window = Some(after.id.clone());
    queue_camera_placement(
        CameraPlacement {
            camera: camera.handle,
            bounds: AreaRect {
                x: x.round(),
                y: y.round(),
                ..bubble
            },
            size_override: CameraSizeOverride::Preserve,
        },
        cx,
    );
}

fn camera_area_bounds(
    display_origin: (f32, f32),
    crop: AreaRect,
    original_size: (f32, f32),
) -> Option<AreaRect> {
    let (original_width, original_height) = original_size;
    let toolbar = camera_window::CAMERA_TOOLBAR_HEIGHT;
    let content_height = (original_height - toolbar).max(0.);
    let content_max = original_width.max(content_height);
    let target_max = 100_f32.max(content_max.min(crop.width.min(crop.height) * 0.5 - toolbar));
    let scale = if content_max > 0. {
        target_max / content_max
    } else {
        1.
    };
    let width = (original_width * scale).round();
    let height = (content_height * scale).round() + toolbar;
    if crop.width <= width + CAMERA_PARK_PADDING * 2.
        || crop.height <= height + CAMERA_PARK_PADDING * 2.
    {
        return None;
    }
    Some(AreaRect {
        x: (crop.x + crop.width - width - CAMERA_PARK_PADDING).round() + display_origin.0,
        y: (crop.y + crop.height - height - CAMERA_PARK_PADDING).round() + display_origin.1,
        width,
        height,
    })
}

fn camera_area_bounds_changed(previous: AreaRect, next: AreaRect) -> bool {
    (previous.x - next.x).abs() > 1.
        || (previous.y - next.y).abs() > 1.
        || (previous.width - next.width).abs() > 1.
        || (previous.height - next.height).abs() > 1.
}

pub fn sync_camera_area(display_id: DisplayId, crop: Option<AreaRect>, cx: &mut App) {
    if !cx.has_global::<AppWindows>()
        || !cx
            .global::<AppWindows>()
            .overlays
            .iter()
            .any(|(display, _)| *display == display_id)
    {
        return;
    }
    let select = TargetSelect::global(cx);
    if select.read(cx).mode != Some(TargetType::Area)
        || select.read(cx).recording_mode == Mode::Screenshot
        || cx.global::<AppWindows>().camera_park.released
    {
        return;
    }
    let Some(crop) = crop else {
        if cx
            .global::<AppWindows>()
            .camera_park
            .area_target
            .as_ref()
            .is_none_or(|(display, _)| *display == display_id)
        {
            revert_camera_park(cx);
            arm_camera_park(TargetType::Area, cx);
        }
        return;
    };
    cx.global_mut::<AppWindows>().camera_park.area_target = Some((display_id.clone(), crop));
    let Some(display) = scap_targets::Display::from_id(&display_id) else {
        return;
    };
    let Some(display_bounds) = display.raw_handle().logical_bounds() else {
        return;
    };
    let Some(camera) = camera_snapshot(cx) else {
        return;
    };
    let park = &mut cx.global_mut::<AppWindows>().camera_park;
    let original = match park.original {
        Some(original) if original.handle == camera.handle => original,
        _ => {
            park.original = Some(camera);
            camera
        }
    };
    let Some(bounds) = camera_area_bounds(
        (
            display_bounds.position().x() as f32,
            display_bounds.position().y() as f32,
        ),
        crop,
        (original.bounds.width, original.bounds.height),
    ) else {
        return;
    };
    if park
        .last_area
        .is_some_and(|last| !camera_area_bounds_changed(last, bounds))
    {
        return;
    }
    park.last_area = Some(bounds);
    queue_camera_placement(
        CameraPlacement {
            camera: camera.handle,
            bounds,
            size_override: CameraSizeOverride::Set(Some((bounds.width, bounds.height))),
        },
        cx,
    );
}

pub fn release_camera_park(cx: &mut App) {
    if !cx.has_global::<AppWindows>() {
        return;
    }
    let park = &mut cx.global_mut::<AppWindows>().camera_park;
    park.original = None;
    park.released = true;
}

fn revert_camera_park(cx: &mut App) {
    let park = &mut cx.global_mut::<AppWindows>().camera_park;
    let original = park.original;
    let mode = park.mode;
    if !park.released {
        park.invalidate_pending();
    }
    park.reset_selection();
    let Some(original) = original else {
        return;
    };
    let Some(camera) = camera_snapshot(cx).filter(|camera| camera.handle == original.handle) else {
        return;
    };
    let (bounds, size_override) = if mode == Some(TargetType::Area) {
        (
            original.bounds,
            CameraSizeOverride::Set(original.picker_size),
        )
    } else {
        (
            AreaRect {
                x: original.bounds.x,
                y: original.bounds.y,
                ..camera.bounds
            },
            CameraSizeOverride::Preserve,
        )
    };
    queue_camera_placement(
        CameraPlacement {
            camera: original.handle,
            bounds,
            size_override,
        },
        cx,
    );
}

/// Hand a camera frame to the preview window. Returns false when no window is
/// open (the pump drops the frame and keeps draining).
pub fn deliver_camera_frame(
    #[cfg(target_os = "macos")] frame: cap_recording::NativeCameraFrame,
    #[cfg(not(target_os = "macos"))] frame: crate::camera_window::CameraPreviewFrame,
    cx: &mut App,
) -> bool {
    if !crate::feeds::Feeds::global(cx)
        .read(cx)
        .accepts_camera_preview(frame.timestamp)
    {
        return false;
    }
    let Some(handle) = cx.global::<AppWindows>().camera else {
        return false;
    };
    #[cfg(not(target_os = "macos"))]
    let previous = camera_preview_is_inline(cx)
        .then(|| {
            handle
                .update(cx, |view, _, cx| view.preview_image(cx))
                .ok()
                .flatten()
        })
        .flatten();
    let delivered = handle
        .update(cx, |view, window, cx| view.frame_arrived(frame, window, cx))
        .is_ok();
    #[cfg(not(target_os = "macos"))]
    if let Some(previous) = previous {
        evict_overlay_camera_image(previous, cx);
    }
    delivered
}

#[cfg(not(target_os = "macos"))]
fn evict_overlay_camera_image(image: Arc<gpui::RenderImage>, cx: &mut App) {
    let overlays = cx.global::<AppWindows>().overlays.clone();
    for (_, overlay) in overlays {
        overlay
            .update(cx, |_, window, _| {
                let _ = window.drop_image(image.clone());
            })
            .ok();
    }
}

// -- Editor -----------------------------------------------------------------

/// The canonical form of a `.cap` path, so the same bundle reached by two
/// spellings is one window. `EditorWindowIds` compares `PathBuf`s directly;
/// canonicalising is strictly the safer version of the same rule.
fn editor_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn screenshot_editor_handle(
    bundle: &Path,
    cx: &App,
) -> Option<WindowHandle<ScreenshotEditorWindow>> {
    let key = editor_key(bundle);
    cx.try_global::<AppWindows>()?
        .screenshot_editors
        .iter()
        .find(|(existing, _)| existing == &key)
        .map(|(_, handle)| *handle)
}

/// The screenshot editor open on `bundle` writes the edits it shows into the
/// capture, staying open (see `save_edits_in_place`). `None` when no editor
/// is open on it.
pub fn save_open_screenshot_edits(
    bundle: &Path,
    cx: &mut App,
) -> Option<tokio::sync::oneshot::Receiver<bool>> {
    let handle = screenshot_editor_handle(bundle, cx)?;
    handle
        .update(cx, |view, window, cx| view.save_edits_in_place(window, cx))
        .ok()
}

/// Whether an editor is open on the capture at `bundle`.
pub fn screenshot_editor_open(bundle: &Path, cx: &App) -> bool {
    let key = editor_key(bundle);
    if OPENING_EDITORS.with(|opening| opening.borrow().contains(&key)) {
        return true;
    }
    cx.try_global::<AppWindows>().is_some_and(|windows| {
        windows
            .screenshot_editors
            .iter()
            .any(|(existing, _)| existing == &key)
    })
}

/// Open (or focus) the editor for a `.cap` bundle.
///
/// `ShowCapWindow::Editor` looks the path up in `EditorWindowIds` and reuses
/// the window it finds (`windows.rs:1164-1181`), so opening the same project
/// twice focuses the first one. It also calls `hide_recording_windows(app,
/// false)` first (`windows.rs:1930`), which hides Main among others, and
/// `openRecording` in the frontend hides the main window again explicitly
/// (`new-main/index.tsx:2925`) -- so the main window going away is both halves
/// of the shipping behaviour, not an invention here.
///
/// Must be reached through `cx.defer` from anything inside an entity update:
/// opening a window paints it synchronously and would double-lease the caller.
pub fn open_editor(project_path: PathBuf, cx: &mut App) {
    open_editor_with_token(project_path, None, cx);
}

pub(crate) fn open_editor_with_token(
    project_path: PathBuf,
    activation_token: Option<String>,
    cx: &mut App,
) {
    let key = editor_key(&project_path);
    let session = RecordingSession::global(cx);
    let preparing = session
        .read(cx)
        .preparing_studio_editor()
        .filter(|pending| editor_key(&pending.project_path) == key)
        .cloned();
    if preparing
        .as_ref()
        .is_some_and(|pending| !pending.capture_stopped)
    {
        return;
    }
    let finalization = preparing.map(|pending| pending.finalization);
    if let Some(window_id) = open_editor_window(project_path, finalization, activation_token, cx) {
        session.update(cx, |session, _| {
            if let Some(pending) = session.preparing_studio_editor_mut()
                && editor_key(&pending.project_path) == key
            {
                pending.presentation = StudioEditorPresentation::Opened(window_id);
            }
        });
    }
}

#[cfg(target_os = "linux")]
const DEFERRED_EDITOR_RETRY: std::time::Duration = std::time::Duration::from_millis(100);
#[cfg(target_os = "linux")]
const DEFERRED_EDITOR_RETRIES: u32 = 600;

#[cfg(target_os = "linux")]
fn schedule_deferred_editor_open(
    project_path: PathBuf,
    key: PathBuf,
    activation_token: Option<String>,
    cx: &mut App,
) {
    let deferred = &mut cx.global_mut::<AppWindows>().deferred_editors;
    if let Some(existing) = deferred.get_mut(&key) {
        if activation_token.is_some() {
            *existing = activation_token;
        }
        return;
    }
    deferred.insert(key.clone(), activation_token);
    tracing::info!(path = %key.display(), "editor window waits for capture to settle");
    cx.spawn(async move |cx| {
        for _ in 0..DEFERRED_EDITOR_RETRIES {
            cx.background_executor().timer(DEFERRED_EDITOR_RETRY).await;
            let step = cx.update(|cx| {
                if !cx.has_global::<AppWindows>()
                    || !cx.global::<AppWindows>().deferred_editors.contains_key(&key)
                {
                    return None;
                }
                Some(!defer_window_until_capture_safe(cx))
            });
            match step {
                Some(true) => {
                    let token = cx.update(|cx| {
                        cx.global_mut::<AppWindows>()
                            .deferred_editors
                            .remove(&key)
                            .flatten()
                    });
                    cx.update(|cx| open_editor_with_token(project_path.clone(), token, cx));
                    return;
                }
                Some(false) => {}
                None => return,
            }
        }
        cx.update(|cx| {
            if !cx.has_global::<AppWindows>()
                || cx
                    .global_mut::<AppWindows>()
                    .deferred_editors
                    .remove(&key)
                    .is_none()
            {
                return;
            }
            if !crate::library::is_fresh_blank(&key) {
                tracing::warn!(
                    path = %key.display(),
                    "capture did not settle; editor remains closed"
                );
                return;
            }
            tracing::warn!(
                path = %key.display(),
                "capture did not settle; discarding the blank project"
            );
            cx.spawn(async move |cx| {
                let deleting = key.clone();
                let target = deleting.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { crate::library::delete_fresh_blank_directory(&target) })
                    .await;
                cx.update(|cx| {
                    if let Err(error) = result {
                        tracing::warn!(
                            path = %deleting.display(),
                            %error,
                            "could not discard untouched blank project; keeping it"
                        );
                    }
                    crate::import::refresh_libraries(cx);
                });
            })
            .detach();
        });
    })
    .detach();
}

fn open_editor_window(
    project_path: PathBuf,
    finalization: Option<StudioFinalization>,
    activation_token: Option<String>,
    cx: &mut App,
) -> Option<gpui::WindowId> {
    let key = editor_key(&project_path);
    #[cfg(target_os = "linux")]
    if defer_window_until_capture_safe(cx) {
        schedule_deferred_editor_open(project_path, key, activation_token, cx);
        return None;
    }
    #[cfg(target_os = "linux")]
    if cx.has_global::<AppWindows>() {
        cx.global_mut::<AppWindows>().deferred_editors.remove(&key);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = &activation_token;
    if cx.global::<AppWindows>().deleting_editors.contains(&key) {
        crate::library::release_fresh_blank(&key, cx);
        tracing::info!(path = %key.display(), "recording deletion is still settling; editor remains closed");
        return None;
    }

    if !crate::library::is_fresh_blank(&key) {
        cx.add_recent_document(&project_path);
    }

    if let Some(window_id) = cx
        .global::<AppWindows>()
        .editors
        .iter()
        .find(|(path, _)| path == &key)
        .map(|(_, handle)| handle.window_id())
    {
        tracing::info!(
            path = %key.display(),
            "editor already open for this project; focusing it"
        );
        hide_main_and_park_camera_preview(cx);
        reveal_editor_window(&key, activation_token, cx);
        return Some(window_id);
    }

    let preferred = size(
        px(editor_window::EDITOR_WIDTH),
        px(editor_window::EDITOR_HEIGHT),
    );
    #[cfg(target_os = "macos")]
    let (bounds, display_id) = match editor_placement::opening_bounds(cx) {
        Some(bounds) => (bounds, None),
        None => opening_window_placement(preferred, cx),
    };
    #[cfg(target_os = "linux")]
    let (bounds, display_id) = if uses_wayland() {
        fitted_editor_placement(preferred, 0.5, cx)
    } else {
        opening_window_placement(preferred, cx)
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let (bounds, display_id) = opening_window_placement(preferred, cx);

    let Some(open_project) = crate::library::ProjectOpenInEditor::begin(&key) else {
        crate::library::release_fresh_blank(&key, cx);
        tracing::info!(path = %key.display(), "project is being edited or deleted; editor remains closed");
        return None;
    };

    let window_bounds = WindowBounds::Windowed(bounds);
    #[cfg(target_os = "linux")]
    let window_bounds = if uses_wayland()
        && editor_window::prefer_maximized(bounds.size.width.into(), bounds.size.height.into())
    {
        WindowBounds::Maximized(bounds)
    } else {
        window_bounds
    };
    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(window_bounds),
            display_id,
            // Native traffic lights, inset to (20, 32):
            // `CapWindowId::Editor::traffic_lights_position` is
            // `Some(Some(LogicalPosition::new(20.0, 32.0)))`, and the header's
            // left group reserves an `h-full w-16` spacer for them.
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Cap Editor".into()),
                appears_transparent: true,
                traffic_light_position: editor_window::TRAFFIC_LIGHTS,
            }),
            app_owns_titlebar_drag: true,
            // An ordinary window that activates the dock icon
            // (`activates_dock()` lists Editor); no level or Spaces treatment.
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(fitted_window_min_size(preferred, bounds)),
            // Opaque, and no native material: `is_transparent()`
            // (`windows.rs:1069-1082`) does not list Editor, and
            // `applyMacOSWindowMaterial` runs only in the `(window-chrome)`
            // layout -- `/editor` is a sibling route, not one of its children.
            ..Default::default()
        },
        {
            let key = key.clone();
            move |window, cx| {
                cx.new(|cx| {
                    let mut editor = EditorWindow::new(key, window, cx);
                    editor.hold_project(open_project);
                    editor
                })
            }
        },
    );

    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("editor window failed to open: {error:#}");
            crate::library::release_fresh_blank(&key, cx);
            return None;
        }
    };

    cx.global_mut::<AppWindows>()
        .editors
        .push((key.clone(), handle));

    handle
        .update(cx, |view, window, cx| {
            platform::kick_display_link(window);
            #[cfg(target_os = "windows")]
            platform::maximize_if_larger_than_work_area(window, cx);
            #[cfg(target_os = "macos")]
            editor_placement::track(window, cx);
            view.focus_root(window, cx);
            tracing::info!(
                number = platform::window_number(window),
                path = %key.display(),
                "editor window opened"
            );
        })
        .ok();

    hide_main_and_park_camera_preview(cx);
    reveal_editor_window(&key, activation_token, cx);
    prewarm_shared_wgpu_device(cx);
    if finalization.is_some() {
        tracing::info!(path = %key.display(), "preparing editor shell created");
        let frame_path = key.clone();
        handle.update(cx, |_, window, _| {
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| {
                    tracing::info!(path = %frame_path.display(), "preparing editor first frame cycle completed");
                });
            });
            window.refresh();
        }).ok();
    }
    load_editor_project(key, handle, finalization, cx);
    Some(handle.window_id())
}

struct CachedWgpuDevice {
    shared: cap_rendering::SharedWgpuDevice,
    lost: Arc<std::sync::atomic::AtomicBool>,
}

static SHARED_WGPU_DEVICE: std::sync::LazyLock<tokio::sync::Mutex<Option<CachedWgpuDevice>>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(None));

impl CachedWgpuDevice {
    fn new(shared: cap_rendering::SharedWgpuDevice) -> Self {
        let lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let lost_flag = lost.clone();
        shared
            .device
            .set_device_lost_callback(move |reason, message| {
                tracing::warn!(?reason, %message, "shared wgpu device lost");
                lost_flag.store(true, std::sync::atomic::Ordering::Release);
            });
        Self { shared, lost }
    }

    fn try_reuse(&self) -> Option<cap_rendering::SharedWgpuDevice> {
        use std::sync::atomic::Ordering;

        if self.lost.load(Ordering::Acquire) {
            return None;
        }
        // wgpu 25 can defer the loss callback until poll, and a driver error
        // while reading the fence can make poll itself panic.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.shared.device.poll(wgpu::PollType::Poll)
        }))
        .ok()?
        .ok()?;
        (!self.lost.load(Ordering::Acquire)).then(|| self.shared.clone())
    }
}

pub(crate) async fn shared_wgpu_device() -> Option<cap_rendering::SharedWgpuDevice> {
    let mut guard = SHARED_WGPU_DEVICE.lock().await;
    if let Some(cached) = guard.as_ref() {
        if let Some(shared) = cached.try_reuse() {
            return Some(shared);
        }
        tracing::warn!("shared wgpu device was lost; recreating");
        *guard = None;
    }
    let started = std::time::Instant::now();
    match cap_rendering::create_shared_device().await {
        Ok(shared) => {
            tracing::info!(
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                software = shared.is_software_adapter,
                "shared wgpu device ready"
            );
            crate::store::EditorPreviewQuality::note_rendering_adapter(shared.is_software_adapter);
            *guard = Some(CachedWgpuDevice::new(shared.clone()));
            Some(shared)
        }
        Err(error) => {
            tracing::warn!(%error, "could not precreate shared wgpu device");
            crate::store::EditorPreviewQuality::note_rendering_adapter(true);
            None
        }
    }
}

/// Set once anything has asked for the shared device -- an editor, a
/// screenshot editor or a recording -- so the launch warmup leaves the GPU to
/// it instead of compiling pipelines alongside.
static GPU_WORK_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "macos")]
fn gpu_work_requested() -> bool {
    GPU_WORK_REQUESTED.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn prewarm_shared_wgpu_device(cx: &App) {
    GPU_WORK_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
    gpui_tokio::Tokio::spawn(cx, async {
        let _ = shared_wgpu_device().await;
    })
    .detach();
}

const LAUNCH_RENDER_WARMUP_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// The first editor open in a process paid for the system font scan, the
/// shared device and the renderer's first pipeline compiles and draw before
/// its first frame: 0.7-1.2 s, against ~0.2 s for every later open. This warms
/// them a few seconds after launch, off the main thread. The layers are
/// dropped again; only the driver's compiled pipelines, the device and the
/// font database stay.
pub(crate) fn schedule_launch_render_warmup(cx: &App) {
    gpui_tokio::Tokio::spawn(cx, async {
        tokio::time::sleep(LAUNCH_RENDER_WARMUP_DELAY).await;
        let started = std::time::Instant::now();
        if tokio::task::spawn_blocking(cap_rendering::prewarm_fonts)
            .await
            .is_err()
        {
            return;
        }
        let fonts_ms = started.elapsed().as_secs_f64() * 1000.0;
        let renderer_ms = warm_renderer().await;
        tracing::info!(fonts_ms, ?renderer_ms, "launch render warmup finished");
    })
    .detach();
}

#[cfg(target_os = "macos")]
async fn warm_renderer() -> Option<f64> {
    if gpu_work_requested() {
        return None;
    }
    let shared = shared_wgpu_device().await?;
    if gpu_work_requested() {
        return None;
    }
    let started = std::time::Instant::now();
    let (device, queue, software) = (
        shared.device.clone(),
        shared.queue.clone(),
        shared.is_software_adapter,
    );
    let mut layers = tokio::task::spawn_blocking(move || {
        (!gpu_work_requested())
            .then(|| cap_rendering::RendererLayers::new_with_options(&device, &queue, software))
    })
    .await
    .ok()??;
    if gpu_work_requested() {
        return None;
    }
    if let Err(error) = cap_rendering::prewarm_first_frame(shared, &mut layers).await {
        tracing::warn!(%error, "launch render warmup frame failed");
    }
    drop(layers);
    Some(started.elapsed().as_secs_f64() * 1000.0)
}

#[cfg(not(target_os = "macos"))]
async fn warm_renderer() -> Option<f64> {
    None
}

fn editor_audio_output() -> Arc<cap_editor::AudioOutput> {
    if std::env::var("CAP_GPUI_MUTE_AUDIO").is_ok_and(|value| value == "1") {
        Arc::new(cap_editor::AudioOutput::new_headless(Box::new(|_, _| {})))
    } else {
        Arc::new(cap_editor::AudioOutput::new())
    }
}

fn start_preparing_editor(
    path: PathBuf,
    handle: WindowHandle<EditorWindow>,
    finalization: StudioFinalization,
    audio_output: Arc<cap_editor::AudioOutput>,
    cx: &mut App,
) -> crate::editor_preparing::PreparingJoin {
    let resolution = editor_window::preview_resolution(
        crate::store::GeneralSettings::load().editor_preview_quality,
    );
    let (consumer, joined, frames) = crate::editor_preparing::spawn(
        finalization,
        resolution,
        audio_output,
        &gpui_tokio::Tokio::handle(cx),
    );
    cx.global_mut::<AppWindows>()
        .preparing_cleanup
        .register(path.clone(), joined.clone());
    let mut updates = consumer.updates();
    handle
        .update(cx, |view, window, cx| {
            view.begin_preparing(consumer);
            cx.notify();
            window.refresh();
        })
        .ok();
    cx.spawn({
        let path = path.clone();
        async move |cx| {
            loop {
                let update = updates.borrow_and_update().clone();
                if let Some(update) = update {
                    let current_window = cx.update(|cx| {
                        cx.global::<AppWindows>()
                            .editors
                            .iter()
                            .any(|(key, current)| {
                                key == &path && current.window_id() == handle.window_id()
                            })
                    });
                    if !current_window
                        || handle
                            .update(cx, |view, window, cx| {
                                view.preparing_progress_arrived(update, window, cx)
                            })
                            .is_err()
                    {
                        return;
                    }
                }
                if updates.changed().await.is_err() {
                    return;
                }
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(preparing) = frames.recv_async().await {
            let frame = match preparing.output {
                cap_editor::EditorFrameOutput::Rgba(frame) => {
                    let image = cx
                        .background_executor()
                        .spawn(async move { editor_window::frame_image(&frame) })
                        .await;
                    let Some(image) = image else { continue };
                    editor_window::EditorPreviewFrame::Image(image)
                }
                #[cfg(target_os = "macos")]
                cap_editor::EditorFrameOutput::Surface(surface) => {
                    editor_window::surface_preview_frame(surface)
                }
                cap_editor::EditorFrameOutput::Nv12(_) => continue,
            };
            let current_window = cx.update(|cx| {
                cx.global::<AppWindows>()
                    .editors
                    .iter()
                    .any(|(key, current)| key == &path && current.window_id() == handle.window_id())
            });
            if !current_window {
                return;
            }
            if handle
                .update(cx, |view, window, cx| {
                    view.preparing_frame_arrived(
                        &preparing.epoch,
                        &preparing.identity,
                        preparing.request.sequence,
                        editor_window::EditorFrame {
                            frame: editor_window::ArrivingFrame::Ready(frame),
                            layout: preparing.layout,
                            number: preparing.request.frame_number,
                        },
                        window,
                        cx,
                    );
                })
                .is_err()
            {
                return;
            }
        }
    })
    .detach();
    joined
}

/// Build the `EditorInstance` and get frame 0 on screen.
///
/// Everything expensive is off the UI thread: the pre-flight validation runs
/// on gpui's background executor, and the instance -- decoders, renderer,
/// preview renderer, all of which are tokio-spawned -- is constructed on the
/// `gpui_tokio` runtime. `EditorInstance::new` on the main thread would block
/// it for however long the first segment takes to open.
fn load_editor_project(
    path: PathBuf,
    handle: WindowHandle<EditorWindow>,
    finalization: Option<StudioFinalization>,
    cx: &mut App,
) {
    load_editor_project_candidate(path, handle, finalization, None, cx);
}

pub(crate) fn retry_preparing_editor(
    path: PathBuf,
    handle: WindowHandle<EditorWindow>,
    previous: Arc<cap_editor::EditorInstance>,
    cx: &mut App,
) {
    load_editor_project_candidate(path, handle, None, Some(previous), cx);
}

fn load_editor_project_candidate(
    path: PathBuf,
    handle: WindowHandle<EditorWindow>,
    finalization: Option<StudioFinalization>,
    previous: Option<Arc<cap_editor::EditorInstance>>,
    cx: &mut App,
) {
    let ordinary_open = finalization.is_none() && previous.is_none();
    let preparing_output = finalization.as_ref().map(|_| editor_audio_output());
    let current_join =
        finalization
            .as_ref()
            .zip(preparing_output.as_ref())
            .map(|(finalization, output)| {
                start_preparing_editor(
                    path.clone(),
                    handle,
                    finalization.clone(),
                    output.clone(),
                    cx,
                )
            });
    let continuing_join = current_join.clone();
    let mut preparing_joins = if previous.is_some() {
        Vec::new()
    } else {
        cx.global_mut::<AppWindows>()
            .preparing_cleanup
            .pending(&path)
    };
    if let Some(joined) = current_join
        && !preparing_joins.iter().any(|pending| pending.same(&joined))
    {
        preparing_joins.push(joined);
    }
    cx.spawn(async move |cx| {
        let finalized = match finalization {
            Some(finalization) => finalization.wait().await,
            None => Ok(()),
        };
        let mut completed_audio = None;
        let mut live_handoff = None;
        for joined in &preparing_joins {
            if finalized.is_ok()
                && continuing_join
                    .as_ref()
                    .is_some_and(|current| current.same(joined))
                && let Some(handoff) = joined.continuing_handoff().await
            {
                match handoff.take_completed_audio().await {
                    Ok(audio) => {
                        completed_audio = Some(audio);
                        live_handoff = Some(handoff);
                        continue;
                    }
                    Err(_) => {
                        handoff.cancel();
                    }
                }
            }
            let completed = match joined.wait().await {
                Ok(completed) => completed,
                Err(message) => {
                    handle
                        .update(cx, |view, window, cx| view.set_error(message, window, cx))
                        .ok();
                    return;
                }
            };
            let audio = completed.take_audio();
            let accepted = handle
                .update(cx, |view, window, cx| {
                    let accepted = view.finish_preparing(&completed);
                    cx.notify();
                    window.refresh();
                    accepted
                })
                .unwrap_or(false);
            if accepted && finalized.is_ok() {
                completed_audio = audio;
            }
        }
        cx.update(|cx| {
            cx.global_mut::<AppWindows>()
                .preparing_cleanup
                .prune_completed()
        });
        if let Err(message) = finalized {
            handle
                .update(cx, |view, window, cx| view.set_error(message, window, cx))
                .ok();
            return;
        }
        if handle.update(cx, |_, _, _| ()).is_err() {
            return;
        }
        if ordinary_open {
            let active = cx.update(|cx| {
                RecordingSession::global(cx)
                    .read(cx)
                    .active_project_dir()
                    .map(Path::to_path_buf)
            });
            let recover_path = path.clone();
            let recovered = cx
                .background_executor()
                .spawn(async move {
                    crate::library::recover_interrupted_for_editing(
                        &recover_path,
                        active.as_deref(),
                        |path| editor_window::preflight(path).is_ok(),
                    )
                })
                .await;
            if let Err(message) = recovered {
                handle
                    .update(cx, |view, window, cx| view.set_error(message, window, cx))
                    .ok();
                return;
            }
        }
        let preflight_path = path.clone();
        let summary = cx
            .background_executor()
            .spawn(async move { editor_window::preflight(&preflight_path) })
            .await;

        let summary = match summary {
            Ok(summary) => summary,
            Err(message) => {
                handle
                    .update(cx, |view, window, cx| view.set_error(message, window, cx))
                    .ok();
                return;
            }
        };
        tracing::info!(
            path = %path.display(),
            clips = summary.timeline.clips.len(),
            duration = format!("{:.3}", summary.duration),
            camera = summary.has_camera,
            cursor = summary.has_cursor_data,
            "editor project validated"
        );
        log_timeline_model(&summary.timeline);
        let recordings = summary.recordings.clone();
        if handle.update(cx, |_, _, _| ()).is_err() {
            return;
        }

        // The frame seam. Bounded and try_send-only: the renderer is already
        // latest-wins (`editor.rs:242-312`), so a full queue means the UI is
        // behind and the newest frame is the one that matters.
        let (frame_tx, frame_rx) = flume::bounded(4);
        let stats = Arc::new(editor_window::PumpStats::default());
        // The playhead seam. `on_state_change` is called from the
        // `cap-playback` OS thread and from tokio workers, so it may only
        // store and poke; the drain below is what touches the entity.
        let (playhead, playhead_rx) = editor_window::PlayheadSignal::new();
        let instance_path = path.clone();
        let task = cx.update(|cx| {
            let frame_stats = stats.clone();
            let playhead = playhead.clone();
            gpui_tokio::Tokio::spawn(cx, async move {
                // `EditorInstance::new`: the real constructor, exactly as the
                // Tauri app calls it (`lib.rs:6592`) -- except under
                // `CAP_GPUI_MUTE_AUDIO=1`, which swaps in the headless audio
                // output (the integration test's constructor) so playback
                // stays silent: verification probes must be able to run while
                // the user is on a call, and the editor otherwise plays the
                // recording's audio through the default output the moment
                // Play is pressed (the stream prewarms at load,
                // `editor_instance.rs:305`). The video pump is identical on
                // both paths.
                //
                let state_cb = editor_window::make_state_callback(playhead);
                let frame_cb = editor_window::make_frame_callback(frame_tx, frame_stats);
                #[cfg(target_os = "macos")]
                let frame_format = cap_editor::EditorFrameFormat::BgraSurface;
                #[cfg(not(target_os = "macos"))]
                let frame_format = cap_editor::EditorFrameFormat::Rgba;
                if let Some(previous) = previous {
                    return previous
                        .recreate_preparing_candidate(state_cb, frame_cb, frame_format)
                        .await;
                }
                let shared_device = shared_wgpu_device().await;
                let instance = cap_editor::EditorInstance::new_with_startup_inputs(
                    instance_path,
                    state_cb,
                    frame_cb,
                    shared_device,
                    frame_format,
                    preparing_output.unwrap_or_else(editor_audio_output),
                    cap_editor::EditorStartupInputs {
                        recordings: Some(recordings),
                        completed_audio,
                    },
                )
                .await?;
                if let Some(handoff) = live_handoff {
                    instance.install_preparing_handoff(&handoff).await?;
                }
                Ok::<_, String>(instance)
            })
        });

        let instance = match task.await {
            Ok(Ok(instance)) => instance,
            Ok(Err(error)) => {
                handle
                    .update(cx, |view, window, cx| view.set_error(error, window, cx))
                    .ok();
                return;
            }
            Err(join_error) => {
                handle
                    .update(cx, |view, window, cx| {
                        view.set_error(tr::dialog::open_recording_failed(join_error), window, cx)
                    })
                    .ok();
                return;
            }
        };

        tracing::info!(path = %path.display(), "editor instance ready");
        let (total, config) = {
            let config = instance.project_config.1.borrow().clone();
            let total = config
                .timeline
                .as_ref()
                .map_or(0.0, |timeline| timeline.duration());
            (total, config)
        };
        let has_camera = instance
            .recordings
            .segments
            .iter()
            .any(|segment| segment.camera.is_some());
        let multiple_clips = instance.recordings.segments.len() > 1;
        log_timeline_model(&editor_timeline::TimelineModel::build(
            &config,
            has_camera,
            multiple_clips,
        ));
        if handle
            .update(cx, |view, window, cx| {
                // Loading controls can queue a save before the engine is ready.
                // Publish the loaded config and instance together so those edits
                // cannot replace the saved project with the initial defaults.
                view.pending_save().borrow_mut().discard();
                view.set_summary(summary, window, cx);
                view.set_project(config, window, cx);
                view.set_instance(instance.clone());
                view.apply_pending_auto_zoom(window, cx);
                view.refine_caption_timings(window, cx);
            })
            .is_err()
        {
            instance.dispose().await;
            return;
        }

        #[cfg(not(target_os = "macos"))]
        let preview_as_image = handle
            .update(cx, |_, window, _| {
                editor_window::preview_as_image(window.gpu_specs())
            })
            .unwrap_or(false);
        cx.spawn({
            let stats = stats.clone();
            let pump_instance = Arc::downgrade(&instance);
            async move |cx| {
                while let Ok((output, layout)) = frame_rx.recv_async().await {
                    let (frame, number) = match output {
                        #[cfg(not(target_os = "macos"))]
                        cap_editor::EditorFrameOutput::Rgba(rgba) if !preview_as_image => {
                            if !editor_window::frame_can_stream(&rgba) {
                                tracing::warn!(
                                    "a rendered frame could not be converted for display"
                                );
                                continue;
                            }
                            let number = rgba.frame_number;
                            (editor_window::ArrivingFrame::Rgba(rgba), number)
                        }
                        cap_editor::EditorFrameOutput::Rgba(rgba) => {
                            let stats = stats.clone();
                            let number = rgba.frame_number;
                            let image = cx
                                .background_executor()
                                .spawn(
                                    async move { editor_window::frame_image_timed(&rgba, &stats) },
                                )
                                .await;
                            let Some(image) = image else {
                                tracing::warn!(
                                    "a rendered frame could not be converted for display"
                                );
                                continue;
                            };
                            (
                                editor_window::ArrivingFrame::Ready(
                                    editor_window::EditorPreviewFrame::Image(image),
                                ),
                                number,
                            )
                        }
                        cap_editor::EditorFrameOutput::Nv12(frame) => {
                            tracing::warn!(
                                number = frame.frame_number,
                                "buffer-backed NV12 preview is unsupported"
                            );
                            continue;
                        }
                        #[cfg(target_os = "macos")]
                        cap_editor::EditorFrameOutput::Surface(surface) => {
                            let number = surface.frame_number;
                            (
                                editor_window::ArrivingFrame::Ready(
                                    editor_window::surface_preview_frame(surface),
                                ),
                                number,
                            )
                        }
                    };
                    if handle
                        .update(cx, |view, window, cx| {
                            if !view.holds_instance(&pump_instance) {
                                return;
                            }
                            view.frame_arrived(
                                editor_window::EditorFrame {
                                    frame,
                                    layout,
                                    number,
                                },
                                window,
                                cx,
                            )
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
        })
        .detach();

        // The playhead drain. The signal is latest-wins, so this reads the
        // atomic rather than a queue: at 60Hz a backlog would only ever
        // describe the past.
        let playhead_instance = Arc::downgrade(&instance);
        let playhead = Arc::downgrade(&playhead);
        cx.spawn(async move |cx| {
            while playhead_rx.recv_async().await.is_ok() {
                let Some(frame) = playhead.upgrade().map(|signal| signal.position()) else {
                    return;
                };
                if handle
                    .update(cx, |view, window, cx| {
                        if view.holds_instance(&playhead_instance) {
                            view.playhead_changed(frame, window, cx);
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();

        // The transport driver: one task, applying the window's desired
        // transport state to the instance. Everything it calls locks
        // `instance.state`, so none of it may run on the UI thread.
        let (transport, driver, engine_stopped_rx) = editor_window::transport();
        let driver_instance = instance.clone();
        cx.update(|cx| {
            gpui_tokio::Tokio::spawn(cx, async move {
                editor_window::run_transport(driver_instance, driver).await;
            })
            .detach();
        });

        // The engine-stop drain: the driver's message that the engine died on
        // its own (end of timeline under a live seek, warmup abort, error),
        // delivered on the main thread like every other foreign-thread seam.
        let stopped_instance = instance.clone();
        cx.spawn(async move |cx| {
            while engine_stopped_rx.recv_async().await.is_ok() {
                if handle
                    .update(cx, |view, window, cx| {
                        if view.is_instance(&stopped_instance) {
                            view.engine_stopped(window, cx);
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();

        load_editor_waveforms(instance.clone(), handle, cx);

        if handle
            .update(cx, |view, window, cx| {
                view.set_transport(transport, stats, total, window, cx)
            })
            .is_err()
        {
            return;
        }

        drive_auto_sidebar(handle, cx).await;
        drive_auto_playback(path, handle, cx).await;
        crate::editor_bench::run(handle, cx).await;
        crate::transcript::automation::run(handle, cx).await;
        drive_auto_export(handle, cx).await;
        crate::editor_hover_bench::run(handle, cx).await;
        crate::editor_latency_bench::run(handle, cx).await;
    })
    .detach();
}

async fn drive_auto_export(handle: WindowHandle<EditorWindow>, cx: &mut gpui::AsyncApp) {
    if let Ok(page) = std::env::var("CAP_GPUI_AUTO_EXPORT_PAGE") {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(300))
            .await;
        let _ = handle.update(cx, |view, window, cx| {
            view.open_export(window, cx);
            if let Some(export) = view.export.as_mut() {
                let flags: Vec<&str> = page.split(',').collect();
                export.advanced_open = flags.contains(&"advanced");
                if flags.contains(&"link") {
                    export.set_destination(crate::editor_export::ExportDestination::Link);
                }
                if flags.contains(&"tracks") {
                    export.use_tracks(None);
                }
            }
            cx.notify();
        });
        return;
    }
    let Some(path) = std::env::var_os("CAP_GPUI_AUTO_EXPORT").map(PathBuf::from) else {
        return;
    };

    cx.background_executor()
        .timer(std::time::Duration::from_millis(300))
        .await;
    if let Ok(style) = std::env::var("CAP_GPUI_AUTO_AUDIO_VISUALS") {
        let _ = handle.update(cx, |view, window, cx| {
            view.enable_audio_visuals_for_automation(&style, window, cx)
        });
        cx.background_executor()
            .timer(std::time::Duration::from_secs(2))
            .await;
    }
    let _ = handle.update(cx, |view, window, cx| {
        view.open_export(window, cx);
        let tracks = std::env::var("CAP_GPUI_AUTO_EXPORT_TRACKS").ok();
        if let Some(export) = view.export.as_mut()
            && let Some(tracks) = tracks.as_deref()
        {
            export.use_tracks(Some(tracks));
        } else if let Some(export) = view.export.as_mut()
            && let Some(format) = path
                .extension()
                .and_then(|extension| extension.to_str())
                .and_then(cap_export::audio::AudioExportFormat::from_extension)
        {
            export.set_destination(crate::editor_export::ExportDestination::File);
            export.format = crate::editor_export::ExportFormatKind::Audio;
            export.audio_format = format;
        } else if let Some(export) = view.export.as_mut() {
            export.set_destination(crate::editor_export::ExportDestination::File);
            export.format = if path.extension().is_some_and(|extension| extension == "gif") {
                crate::editor_export::ExportFormatKind::Gif
            } else {
                crate::editor_export::ExportFormatKind::Mp4
            };
            if export.format == crate::editor_export::ExportFormatKind::Gif {
                if export.resolution == crate::editor_export::ExportResolution::P4k {
                    export.resolution = crate::editor_export::ExportResolution::P1080;
                }
                if export.fps > 30 {
                    export.fps = 30;
                }
            }
        }
        view.normalize_loaded_export_options();
        tracing::info!(path = %path.display(), "auto editor export requested");
        view.start_export(window, cx);
    });
}

/// One line per timeline load naming every row and its segment count. The
/// track set is derived from the project's own content, so this is how a
/// fixture is checked to have actually deserialised rather than falling back
/// to the default config.
fn log_timeline_model(model: &editor_timeline::TimelineModel) {
    tracing::info!(
        rows = model.rows.len(),
        track_height = model.track_height(),
        total = format!("{:.3}", model.total_duration),
        clip = model.clips.len(),
        zoom = model.zoom.len(),
        scene = model.scene.len(),
        three_d = model.three_d.len(),
        text = model.text.len(),
        mask = model.mask.len(),
        audio = model.audio.len(),
        caption = model.caption.len(),
        keyboard = model.keyboard.len(),
        "editor timeline model"
    );
}

/// The clip track's waveforms (`get_mic_waveforms` / `get_system_audio_waveforms`,
/// `apps/desktop/src-tauri/src/lib.rs:4392-4434`).
///
/// Deliberately fire-and-forget, exactly as the frontend's own
/// `commands.getMicWaveforms().then(setMicWaveforms)` is
/// (`ED/context.ts:1526-1539`): the decode runs in the background after the
/// editor opens and may resolve well after the first frame, so nothing waits on
/// it and a failed track simply renders as an empty waveform. `AudioLoader::get`
/// awaits a tokio watch channel, so it runs on the tokio runtime; the peak
/// extraction itself is a per-sample loop over a whole track, which goes to the
/// background executor rather than the UI thread.
fn load_editor_waveforms(
    instance: Arc<cap_editor::EditorInstance>,
    handle: WindowHandle<EditorWindow>,
    cx: &mut gpui::AsyncApp,
) {
    cx.spawn(async move |cx| {
        let task = cx.update(|cx| {
            gpui_tokio::Tokio::spawn(cx, async move {
                let mut mic = Vec::with_capacity(instance.segment_medias.len());
                let mut system = Vec::with_capacity(instance.segment_medias.len());
                for segment in instance.segment_medias.iter() {
                    for (loader, out) in [
                        (&segment.audio, &mut mic),
                        (&segment.system_audio, &mut system),
                    ] {
                        out.push(loader.get().await.ok().flatten());
                    }
                }
                (mic, system)
            })
        });
        let Ok((mic, system)) = task.await else {
            return;
        };
        let peaks = cx
            .background_executor()
            .spawn(async move {
                let [mic, system] = [mic, system].map(|tracks| {
                    tracks
                        .into_iter()
                        .map(|audio| {
                            Arc::new(match audio {
                                Some(audio) => editor_timeline::waveform_peaks(
                                    &audio.sample_slices().collect::<Vec<_>>(),
                                    audio.channels(),
                                ),
                                None => Vec::new(),
                            })
                        })
                        .collect::<Vec<_>>()
                });
                (mic, system)
            })
            .await;
        let _ = handle.update(cx, |view, window, cx| {
            tracing::info!(
                mic = peaks.0.iter().filter(|peaks| !peaks.is_empty()).count(),
                system = peaks.1.iter().filter(|peaks| !peaks.is_empty()).count(),
                "editor waveforms ready"
            );
            view.set_waveforms(peaks.0, peaks.1, window, cx)
        });
    })
    .detach();
}

/// `CAP_GPUI_AUTO_SIDEBAR=<tab>[:<scroll>]` selects a config-sidebar tab and
/// optionally scrolls its body, `CAP_GPUI_AUTO_CAMERA3D=add[:<time>]|auto`
/// makes a 3D shot, and `CAP_GPUI_AUTO_SELECT=<track>:<i>[,<i>]` selects
/// timeline segments so their panel opens. In debug builds
/// `CAP_GPUI_AUTO_PANEL=style|transcript|clips` switches the side panel's tab
/// first, the way a click on its switcher does.
///
/// They exist for the same reason as every other `CAP_GPUI_AUTO_*` hook, plus
/// one specific to this pane: **a synthetic wheel does not scroll the sidebar's
/// body.** A `CGEvent` scroll delivered over the sidebar reaches the app (the
/// timeline's own wheel handler logs one when the pointer is over the strip)
/// but moves nothing when it lands on the scroll body, so a tab taller than
/// 470px cannot be photographed below the fold without this.
async fn drive_auto_sidebar(handle: WindowHandle<EditorWindow>, cx: &mut gpui::AsyncApp) {
    let panel = std::env::var("CAP_GPUI_AUTO_PANEL")
        .ok()
        .filter(|_| cfg!(debug_assertions));
    let tab = std::env::var("CAP_GPUI_AUTO_SIDEBAR").ok();
    let select = std::env::var("CAP_GPUI_AUTO_SELECT").ok();
    let canvas = std::env::var("CAP_GPUI_AUTO_CANVAS").ok();
    let crop = std::env::var("CAP_GPUI_AUTO_CROP").ok();
    let clip_menu = std::env::var("CAP_GPUI_AUTO_CLIP_MENU").ok();
    let camera3d = std::env::var("CAP_GPUI_AUTO_CAMERA3D").ok();
    let add_track = std::env::var("CAP_GPUI_AUTO_ADD_TRACK").ok();
    let transition = std::env::var("CAP_GPUI_AUTO_TRANSITION").ok();
    let generate_zoom =
        std::env::var("CAP_GPUI_AUTO_GENERATE_ZOOM").is_ok_and(|value| value == "1");
    let pick_background =
        std::env::var("CAP_GPUI_AUTO_PICK_BACKGROUND").is_ok_and(|value| value == "1");
    let desktop_background =
        std::env::var("CAP_GPUI_AUTO_DESKTOP_BACKGROUND").is_ok_and(|value| value == "1");
    if panel.is_none()
        && tab.is_none()
        && select.is_none()
        && canvas.is_none()
        && crop.is_none()
        && clip_menu.is_none()
        && camera3d.is_none()
        && add_track.is_none()
        && transition.is_none()
        && !generate_zoom
        && !pick_background
        && !desktop_background
    {
        return;
    }
    cx.background_executor()
        .timer(std::time::Duration::from_millis(1200))
        .await;

    if desktop_background {
        handle
            .update(cx, |view, window, cx| {
                view.import_desktop_background(window, cx)
            })
            .ok();
    }

    if let Some(name) = panel {
        let started = std::time::Instant::now();
        while !handle
            .update(cx, |view, _, _| view.project_ready())
            .unwrap_or(true)
            && started.elapsed() < std::time::Duration::from_secs(20)
        {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
        }
        handle
            .update(cx, |view, window, cx| {
                view.auto_select_panel(&name, window, cx)
            })
            .ok();
    }

    if let Some(spec) = tab {
        let (name, scroll) = match spec.split_once(':') {
            Some((name, scroll)) => (name.to_string(), scroll.parse::<f32>().ok()),
            None => (spec, None),
        };
        handle
            .update(cx, |view, window, cx| {
                view.auto_select_sidebar_tab(&name, scroll, window, cx)
            })
            .ok();
    }

    // `CAP_GPUI_AUTO_CAMERA3D=add[:<time>]|auto`: make a 3D shot the way the
    // lane's own chips make one. Before the selection hook, so a probe can
    // create a shot and then photograph its panel.
    if let Some(spec) = camera3d {
        handle
            .update(cx, |view, window, cx| view.auto_camera3d(&spec, window, cx))
            .ok();
    }

    if generate_zoom {
        handle
            .update(cx, |view, window, cx| view.generate_auto_zoom(window, cx))
            .ok();
    }

    if pick_background {
        handle
            .update(cx, |view, window, cx| {
                view.pick_background_image(window, cx)
            })
            .ok();
    }

    if let Some(spec) = select {
        handle
            .update(cx, |view, _window, cx| view.auto_select_segments(&spec, cx))
            .ok();
    }

    // `CAP_GPUI_AUTO_CANVAS=1`: select the on-canvas display box, which a
    // click on it does. Before the crop hook, because opening the crop dialog
    // hides the overlay.
    if std::env::var("CAP_GPUI_AUTO_CANVAS").is_ok_and(|value| value == "1") {
        handle
            .update(cx, |view, window, cx| view.auto_canvas_select(window, cx))
            .ok();
    }

    // `CAP_GPUI_AUTO_CROP=1[:16x9][:nosnap]`: open the crop dialog through the
    // toolbar's own handler.
    if let Ok(spec) = std::env::var("CAP_GPUI_AUTO_CROP")
        && !spec.is_empty()
    {
        handle
            .update(cx, |view, window, cx| view.auto_crop(&spec, window, cx))
            .ok();
    }

    // `CAP_GPUI_AUTO_CLIP_MENU=<index>[:split]`: open clip `<index>`'s settings
    // menu the way a right-click on it does, optionally splitting the first
    // clip at 40% first so the merge rows have a neighbour to act on.
    if let Some(spec) = clip_menu {
        handle
            .update(cx, |view, window, cx| {
                view.auto_clip_menu(&spec, window, cx)
            })
            .ok();
    }

    // `CAP_GPUI_AUTO_TRANSITION=<index>[:<kind>]`: open the popover for the
    // transition into clip `<index>` (adding a cross dissolve first if the
    // cut has none, and switching it to `<kind>` when given), the way a click
    // on the transition does.
    if let Some(spec) = transition {
        handle
            .update(cx, |view, window, cx| {
                view.auto_transition(&spec, window, cx)
            })
            .ok();
    }

    // `CAP_GPUI_AUTO_ADD_TRACK=1` opens the add-track tray;
    // `CAP_GPUI_AUTO_ADD_TRACK=<text|mask|style|audio|...>` opens it and picks
    // that tile, then treats the player as hovered so its overlay draws.
    if let Some(spec) = add_track {
        handle
            .update(cx, |view, window, cx| {
                view.auto_add_track(&spec, window, cx)
            })
            .ok();
    }
}

/// `CAP_GPUI_AUTO_PLAYBACK=<seconds>` presses play once the project is up and
/// pauses N seconds later; `CAP_GPUI_AUTO_PLAYBACK_TORTURE=<cycles>` runs
/// play/pause/seek cycles instead. Both exist for the same reason as every
/// other `CAP_GPUI_AUTO_*` hook: unprivileged synthetic clicks are dropped, so
/// a verification run needs a way to press the button.
async fn drive_auto_playback(
    project_path: PathBuf,
    handle: WindowHandle<EditorWindow>,
    cx: &mut gpui::AsyncApp,
) {
    let play_secs = std::env::var("CAP_GPUI_AUTO_PLAYBACK")
        .ok()
        .and_then(|value| value.parse::<f64>().ok());
    let torture = std::env::var("CAP_GPUI_AUTO_PLAYBACK_TORTURE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok());
    // `CAP_GPUI_AUTO_SEEK=0.6`: a paused seek to 60% along the timeline, the
    // way a click on the ruler there does it.
    let seek = std::env::var("CAP_GPUI_AUTO_SEEK")
        .ok()
        .and_then(|value| value.parse::<f64>().ok());
    let seek_time = std::env::var("CAP_GPUI_AUTO_SEEK_TIME")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
    // `CAP_GPUI_AUTO_SCRUB_PLAYING=<n>`: a synthetic ruler drag during
    // playback -- n seeks at 33ms intervals sweeping 20% to 70% of the
    // timeline. This is the live-seek path's perf gate: every seek lands on a
    // RUNNING engine through `seek_to_time`, exactly as a real drag does.
    let scrub_playing = std::env::var("CAP_GPUI_AUTO_SCRUB_PLAYING")
        .ok()
        .and_then(|value| value.parse::<u32>().ok());
    // `CAP_GPUI_AUTO_FRAME_STATS=<seconds>`: redraw every frame for that long
    // and log the frame intervals, alongside any playback below.
    let frame_stats = std::env::var("CAP_GPUI_AUTO_FRAME_STATS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok());
    if play_secs.is_none()
        && torture.is_none()
        && seek.is_none()
        && seek_time.is_none()
        && scrub_playing.is_none()
        && frame_stats.is_none()
    {
        return;
    }

    let sleep = |cx: &gpui::AsyncApp, millis: u64| {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(millis))
    };
    // Let the first frame land and the decoders warm before the stopwatch
    // starts, the way a human would.
    sleep(cx, 1500).await;

    if let Some(cycles) = torture {
        tracing::info!(cycles, "auto playback torture: start");
        for cycle in 0..cycles {
            if handle
                .update(cx, |view, window, cx| view.toggle_play(window, cx))
                .is_err()
            {
                return;
            }
            sleep(cx, 320).await;
            if handle
                .update(cx, |view, window, cx| view.toggle_play(window, cx))
                .is_err()
            {
                return;
            }
            sleep(cx, 80).await;
            // A deterministic walk over the timeline rather than a random one,
            // so a failure is reproducible.
            let fraction = (cycle % 7) as f64 / 7.0;
            if handle
                .update(cx, |view, window, cx| {
                    view.seek_fraction(fraction, window, cx)
                })
                .is_err()
            {
                return;
            }
            sleep(cx, 120).await;
            tracing::info!(cycle = cycle + 1, "auto playback torture: cycle done");
        }
        tracing::info!(cycles, "auto playback torture: complete");
    }

    if let Some(fraction) = seek {
        handle
            .update(cx, |view, window, cx| {
                view.seek_fraction(fraction, window, cx)
            })
            .ok();
        tracing::info!(fraction, "auto seek");
    }

    if let Some(seconds) = seek_time {
        handle
            .update(cx, |view, _window, cx| {
                let seconds = seconds.min(view.total_duration());
                view.seek_to_time(seconds, cx);
                tracing::info!(seconds, "auto seek to recording time");
            })
            .ok();
    }

    if let Some(n) = scrub_playing {
        if handle
            .update(cx, |view, window, cx| view.toggle_play(window, cx))
            .is_err()
        {
            return;
        }
        sleep(cx, 800).await;
        tracing::info!(n, "auto scrub-while-playing: start");
        for i in 0..n {
            let fraction = 0.2 + 0.5 * (i as f64 / n.max(1) as f64);
            if handle
                .update(cx, |view, window, cx| {
                    view.seek_fraction(fraction, window, cx)
                })
                .is_err()
            {
                return;
            }
            sleep(cx, 33).await;
        }
        tracing::info!("auto scrub-while-playing: drag done");
        sleep(cx, 2000).await;
        handle
            .update(cx, |view, _window, cx| view.stop_for_measurement(cx))
            .ok();
    }

    // `CAP_GPUI_AUTO_EDITOR_CLOSE=<secs>`: close the editor that many seconds
    // into playback, through `performClose:` -- the traffic light's own path,
    // so the window's `on_window_should_close` handler and `editor_closed`
    // both run. Proof that a playing editor tears down cleanly.
    // Once only: the reopened editor runs the same code with the same
    // environment, and a second close would be an infinite loop rather than a
    // test.
    static CLOSE_SCENARIO_DONE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    let close_after = std::env::var("CAP_GPUI_AUTO_EDITOR_CLOSE")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|_| !CLOSE_SCENARIO_DONE.swap(true, std::sync::atomic::Ordering::SeqCst));

    if let Some(seconds) = frame_stats {
        handle
            .update(cx, |view, window, cx| {
                view.measure_frame_times(seconds, window, cx)
            })
            .ok();
    }

    if let Some(secs) = play_secs {
        cx.update(|cx| cx.activate(true));
        if handle
            .update(cx, |_, window, _| window.activate_window())
            .is_err()
        {
            return;
        }
        sleep(cx, 200).await;
        if handle
            .update(cx, |view, window, cx| {
                tracing::info!(active = window.is_window_active(), "auto playback focus");
                view.toggle_play(window, cx)
            })
            .is_err()
        {
            return;
        }
        tracing::info!(secs, "auto playback: playing");
        if let Some(close_after) = close_after {
            sleep(cx, (close_after * 1000.0) as u64).await;
            let native = handle
                .update(cx, |_, window, _| platform::native_window(window))
                .ok()
                .flatten();
            tracing::info!(
                close_after,
                "auto playback: closing the editor mid-playback"
            );
            if let Some(native) = &native {
                platform::close_native(native);
            }
            // ...and open it again, to prove the teardown left nothing
            // behind. The second window takes the ordinary path: its own
            // instance, its own pump, its own transport.
            sleep(cx, 2000).await;
            tracing::info!("auto playback: reopening the editor");
            cx.update(|cx| open_editor(project_path, cx));
            return;
        }
        sleep(cx, (secs * 1000.0) as u64).await;
        handle
            .update(cx, |view, _window, cx| view.stop_for_measurement(cx))
            .ok();
    }
}

/// Whether closing an editor window should bring the main window back.
///
/// `restore_main_windows_if_no_editors` (`lib.rs:6242-6262`), transcribed:
/// the main window is reshown only once the last editor of either kind is
/// gone **and no Settings window exists** -- the Tauri arm is
/// `if CapWindowId::Settings.get(app).is_none() { main.show() }`. Closing an
/// editor opened from the Settings recordings page therefore leaves Settings
/// as the frontmost surface (AppKit hands it key status as the editor goes
/// away) rather than revealing main over it. The idle gate is this port's
/// own: during a recording the main window is deliberately hidden and the
/// session observer restores it when the recording ends. `keep_hidden` is
/// the `keepMainHiddenAfterEditor` setting.
fn reveal_main_after_editor_close(
    editors_left: usize,
    settings_open: bool,
    idle: bool,
    main_closed_by_user: bool,
    keep_hidden: bool,
) -> bool {
    editors_left == 0 && !settings_open && idle && !main_closed_by_user && !keep_hidden
}

thread_local! {
    /// The app that was in front when the first screenshot editor opened.
    static EDITOR_RETURN_APP: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

/// The app to hand focus back to as a screenshot editor closes: the one the
/// user was in when the editors opened, once none is left, unless Settings
/// is open (the user is in Cap).
fn focus_after_editor_close(
    screenshot_editors_left: usize,
    settings_open: bool,
    return_app: Option<i32>,
) -> Option<i32> {
    return_app.filter(|_| screenshot_editors_left == 0 && !settings_open)
}

/// Whether `keepMainHiddenAfterEditor` is the only thing keeping the main
/// window away. Nothing of Cap is on screen then, so the idle camera and
/// microphone are released, as they are when the video editor opens; the
/// screenshot editor opens without doing that. A recorder reopened with the
/// editor still up (`main_hidden` false) keeps its inputs.
fn main_kept_hidden_after_editor_close(
    editors_left: usize,
    settings_open: bool,
    idle: bool,
    main_closed_by_user: bool,
    keep_hidden: bool,
    main_hidden: bool,
) -> bool {
    keep_hidden
        && main_hidden
        && reveal_main_after_editor_close(
            editors_left,
            settings_open,
            idle,
            main_closed_by_user,
            false,
        )
}

/// An editor window is going away. `CapWindowId::Editor`'s `Destroyed` arm
/// drops it from `EditorWindowIds`, disposes the instance, and calls
/// `restore_main_windows_if_no_editors` (`lib.rs:5777-5792`) -- so the main
/// window comes back only once the last editor has closed, and never over an
/// open Settings window ([`reveal_main_after_editor_close`]).
pub fn editor_closed(project_path: &Path, window_id: gpui::WindowId, cx: &mut App) {
    let key = editor_key(project_path);
    let Some(handle) =
        take_editor_window(&mut cx.global_mut::<AppWindows>().editors, &key, window_id)
    else {
        return;
    };

    RecordingSession::global(cx).update(cx, |session, _| {
        if let Some(pending) = session.preparing_studio_editor_mut()
            && editor_key(&pending.project_path) == key
        {
            pending.presentation.closed(window_id);
        }
    });

    handle.update(cx, |view, _, _| view.cancel_preparing()).ok();
    let preparing_joins = cx
        .global_mut::<AppWindows>()
        .preparing_cleanup
        .pending(&key);
    cx.spawn(async move |cx| {
        for joined in preparing_joins {
            if let Err(error) = joined.wait().await {
                tracing::warn!(%error, "Closed preparing editor cleanup failed");
                return;
            }
        }
        cx.update(|cx| {
            cx.global_mut::<AppWindows>()
                .preparing_cleanup
                .prune_completed()
        });
    })
    .detach();

    // `onCleanup(() => { clearTimeout(saveTimer); flushProjectConfig() })`
    // (`ED/context.ts:1246-1252`): a `.cap` closed inside the 250ms save
    // debounce still gets its last edit written.
    let discard_blank = crate::library::is_fresh_blank(&key);
    if let Ok(pending) = handle.update(cx, |view, _window, _cx| view.pending_save()) {
        if discard_blank {
            pending.borrow_mut().discard();
        } else {
            pending.borrow_mut().flush();
        }
    }
    let unused_media = (!discard_blank)
        .then(|| {
            handle
                .update(cx, |view, _window, _cx| view.unused_media_request())
                .ok()
                .flatten()
        })
        .flatten();
    let instance = handle
        .update(cx, |view, _window, _cx| view.take_instance())
        .ok()
        .flatten();
    if discard_blank {
        discard_fresh_blank_after_close(key.clone(), instance, cx);
    } else if let Some(instance) = instance {
        let refresh =
            gpui_tokio::Tokio::spawn(cx, async move { instance.dispose_with_thumbnail().await });
        let closed = key.clone();
        cx.spawn(async move |cx| {
            let refreshed = refresh.await.unwrap_or(false);
            cx.update(|cx| {
                if refreshed {
                    refresh_library_after_delete(cx);
                    let main = cx.global::<AppWindows>().main;
                    main.update(cx, |view, window, cx| view.refresh_open_library(window, cx))
                        .ok();
                }
                clean_unused_media(closed, unused_media, cx);
            });
        })
        .detach();
    }

    restore_after_editor_close(&key, cx);
}

fn discard_fresh_blank_after_close(
    key: PathBuf,
    instance: Option<Arc<cap_editor::EditorInstance>>,
    cx: &mut App,
) {
    let windows = cx.global_mut::<AppWindows>();
    windows.deleting_editors.insert(key.clone());
    let release = instance.map(|instance| {
        gpui_tokio::Tokio::spawn(cx, async move { release_editor_instance(instance).await })
    });
    cx.spawn(async move |cx| {
        if let Some(release) = release {
            let _ = release.await;
        }
        let deleting = key.clone();
        let result = cx
            .background_executor()
            .spawn(async move { crate::library::delete_fresh_blank_directory(&deleting) })
            .await;
        cx.update(|cx| {
            cx.global_mut::<AppWindows>().deleting_editors.remove(&key);
            if let Err(error) = result {
                tracing::warn!(
                    path = %key.display(),
                    %error,
                    "could not discard untouched blank project; keeping it"
                );
            }
            crate::import::refresh_libraries(cx);
        });
    })
    .detach();
}

/// Runs once the closed editor's engine has let go of the media, off the UI
/// thread, on a thread of its own (see `unused_media::move_to_trash`).
fn clean_unused_media(key: PathBuf, request: Option<crate::unused_media::Request>, cx: &mut App) {
    let Some(request) = request else {
        cx.background_executor()
            .spawn(async move { crate::unused_media::trash_leftovers(key) })
            .detach();
        return;
    };
    if let Some(reason) = unused_media_busy(&key, cx) {
        tracing::info!(path = %key.display(), reason, "Kept unused clip media");
        return;
    }
    let (ready_tx, ready_rx) = flume::bounded(1);
    let project = key.clone();
    let spawned = std::thread::Builder::new()
        .name("unused-media".into())
        .spawn(move || {
            let free = crate::unused_media::wait_until_free(&project, &request);
            ready_tx.send((free, request)).ok();
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "Could not start the unused clip media cleanup");
        return;
    }
    cx.spawn(async move |cx| {
        if let Ok((free, request)) = ready_rx.recv_async().await {
            cx.update(|cx| start_unused_media_cleanup(key, request, free, cx));
        }
    })
    .detach();
}

/// Everything that keeps a closed editor's project out of reach of the
/// cleanup, checked again once the media is free, since the project may have
/// been opened, exported or deleted while the cleanup waited.
fn unused_media_busy(key: &Path, cx: &App) -> Option<&'static str> {
    let session = RecordingSession::global(cx);
    let session = session.read(cx);
    let windows = cx.global::<AppWindows>();
    crate::unused_media::Busy {
        open_in_editor: windows.editors.iter().any(|(path, _)| path == key)
            || crate::library::ensure_not_open_in_editor(key).is_err(),
        deleting: windows.deleting_editors.contains(key) || crate::library::is_being_deleted(key),
        recording: crate::library::is_recording_in_progress(key)
            || session
                .active_project_dir()
                .is_some_and(|path| editor_key(path) == key)
            || session
                .preparing_studio_editor()
                .is_some_and(|pending| editor_key(&pending.project_path) == key),
        exporting_or_uploading: crate::recordings_overlay::work_in_flight(cx),
        automation: crate::automation::studio_rules_running(key),
    }
    .reason()
}

fn start_unused_media_cleanup(
    key: PathBuf,
    request: crate::unused_media::Request,
    free: bool,
    cx: &mut App,
) {
    if !free {
        tracing::info!(path = %key.display(), reason = "media still in use", "Kept unused clip media");
        return;
    }
    if let Some(reason) = unused_media_busy(&key, cx) {
        tracing::info!(path = %key.display(), reason, "Kept unused clip media");
        return;
    }
    let Some(claim) = crate::unused_media::Claim::take(&key) else {
        return;
    };
    let (done_tx, done_rx) = flume::bounded(1);
    let project = key.clone();
    let spawned = std::thread::Builder::new()
        .name("unused-media".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            let outcome = match cap_recording::upload_resume::UploadLock::acquire(&project) {
                Ok(_lock) => crate::unused_media::run(&project, &request),
                Err(error) => Err(format!("project in use: {error}")),
            };
            drop(claim);
            let elapsed_ms = started.elapsed().as_millis() as u64;
            match &outcome {
                Ok(outcome) => {
                    let trashed = crate::unused_media::trash_staged(
                        &project,
                        &crate::unused_media::move_to_trash,
                    );
                    tracing::info!(path = %project.display(), ?outcome, ?trashed, elapsed_ms, "Unused clip media cleanup finished");
                }
                Err(error) => {
                    tracing::warn!(path = %project.display(), %error, elapsed_ms, "Unused clip media cleanup failed");
                }
            }
            done_tx
                .send(matches!(
                    outcome,
                    Ok(crate::unused_media::Outcome::Cleaned { .. })
                ))
                .ok();
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "Could not start the unused clip media cleanup");
        return;
    }
    cx.spawn(async move |cx| {
        if done_rx.recv_async().await.unwrap_or(false) {
            cx.update(|cx| crate::recordings_overlay::project_changed(&key, cx));
        }
    })
    .detach();
}

fn take_editor_window(
    editors: &mut Vec<(PathBuf, WindowHandle<EditorWindow>)>,
    key: &Path,
    window_id: gpui::WindowId,
) -> Option<WindowHandle<EditorWindow>> {
    let index = editors
        .iter()
        .position(|(path, handle)| path == key && handle.window_id() == window_id)?;
    Some(editors.remove(index).1)
}

fn restore_after_editor_close(key: &Path, cx: &mut App) {
    let session = RecordingSession::global(cx);
    if session.read(cx).phase == Phase::Idle
        && session
            .read(cx)
            .editor_recording_target()
            .is_some_and(|path| editor_key(&path) == key)
    {
        if clean_capture_owned(cx) {
            cancel_clean_capture(cx);
        } else {
            abort_editor_recording_flow(cx);
        }
    }

    let windows = cx.global::<AppWindows>();
    let editors_left = windows.editors.len() + windows.screenshot_editors.len();
    let settings_open = windows.settings.is_some();
    let main_closed_by_user = windows.main_closed_by_user;
    let main_hidden = windows.main_hidden_by_app;
    let keep_hidden = crate::store::GeneralSettings::load().keep_main_hidden_after_editor;
    tracing::info!(
        path = %key.display(),
        editors_left,
        settings_open,
        main_closed_by_user,
        keep_hidden,
        "editor window closed"
    );
    let session = session.read(cx);
    let capture_safe = session.phase == Phase::Idle || session.capture_stopped_for_editor();
    if reveal_main_after_editor_close(
        editors_left,
        settings_open,
        capture_safe,
        main_closed_by_user,
        keep_hidden,
    ) {
        show_main_window(cx);
    } else {
        if main_kept_hidden_after_editor_close(
            editors_left,
            settings_open,
            capture_safe,
            main_closed_by_user,
            keep_hidden,
            main_hidden,
        ) {
            park_idle_camera_preview(cx);
        }
        // A dock-activating window closed; the policy has to be recomputed
        // even when the main window is not the thing coming back.
        crate::menus::schedule_dock_sync(cx);
    }
}

fn editor_deletion_allowed(
    project_path: &Path,
    handle: WindowHandle<EditorWindow>,
    cx: &App,
) -> Result<(), String> {
    if !crate::library::known_recordings_dirs().iter().any(|root| {
        root.canonicalize()
            .is_ok_and(|root| project_path != root && project_path.starts_with(root))
    }) {
        return Err(tr::dialog::delete_recording::outside_library().into());
    }
    let windows = cx.global::<AppWindows>();
    if windows.deleting_editors.contains(project_path) {
        return Err(tr::dialog::delete_recording::already_deleting().into());
    }
    if !windows
        .editors
        .iter()
        .any(|(path, current)| path == project_path && *current == handle)
    {
        return Err(tr::dialog::delete_recording::editor_changed().into());
    }
    let session = RecordingSession::global(cx);
    if session.read(cx).phase != Phase::Idle
        || session.read(cx).editor_recording_target().is_some()
        || clean_capture_owned(cx)
    {
        return Err(tr::dialog::delete_recording::recording_active().into());
    }
    let editor = handle
        .read(cx)
        .map_err(|_| tr::dialog::delete_recording::editor_closed())?;
    if let Some(reason) = editor.deletion_blocked_reason() {
        return Err(reason.into());
    }
    Ok(())
}

pub(crate) fn request_editor_deletion(
    project_path: PathBuf,
    handle: WindowHandle<EditorWindow>,
    cx: &mut App,
) {
    let key = editor_key(&project_path);
    cx.spawn(async move |cx| {
        if let Err(error) = cx.update(|cx| editor_deletion_allowed(&key, handle, cx)) {
            platform::alert_dialog(tr::dialog::delete_recording::retained_title(), &error);
            return;
        }
        if !platform::confirm_dialog(
            "Cap",
            tr::main::delete_recording_confirm(),
            tr::common::yes(),
            tr::common::no(),
            false,
        ) {
            return;
        }
        cx.update(|cx| crate::library::release_fresh_blank(&key, cx));
        close_editor_and_delete(key, handle, cx).await;
    })
    .detach();
}

/// Deletes a recording the user confirmed from the library (the Settings
/// recordings row or a main window library card). When an editor window has
/// it open, that editor is closed the way its own Delete closes it, and the
/// delete starts once the engine has let go of the media, so the delete is
/// not refused and does not pull the folder from under a live editor.
/// A delete requested while an earlier one is still closing the editor joins
/// that one: it holds the recording until the editor lets go, so a second
/// delete would only fail and report an error for a delete that succeeds.
/// Returns false when no editor has the recording open, leaving the delete to
/// the caller.
pub(crate) fn delete_closing_open_editor(project_path: &Path, cx: &mut App) -> bool {
    let key = editor_key(project_path);
    if cx.global::<AppWindows>().deleting_editors.contains(&key) {
        tracing::info!(path = %key.display(), "recording is already being deleted");
        return true;
    }
    let Some(handle) = editor_window_handle(project_path, cx) else {
        return false;
    };
    cx.spawn(async move |cx| close_editor_and_delete(key, handle, cx).await)
        .detach();
    true
}

/// Closes an editor window so its project can be deleted. Refuses, leaving
/// the window open and registered, while the editor is busy with something
/// that must not be cut short (an export, a clip import, still opening) or
/// cannot save its last edit.
fn close_editor_for_deletion(
    key: &Path,
    handle: WindowHandle<EditorWindow>,
    cx: &mut App,
) -> Result<Option<Arc<cap_editor::EditorInstance>>, String> {
    let windows = cx.global_mut::<AppWindows>();
    windows.deleting_editors.insert(key.to_path_buf());
    windows.editors.retain(|(_, current)| *current != handle);
    let result = handle.update(cx, |view, window, cx| {
        let instance = view.prepare_for_deletion(cx)?;
        window.remove_window();
        Ok::<_, String>(instance)
    });
    match result {
        Ok(Ok(instance)) => Ok(instance),
        Ok(Err(error)) => {
            let windows = cx.global_mut::<AppWindows>();
            windows.deleting_editors.remove(key);
            windows.editors.push((key.to_path_buf(), handle));
            Err(error)
        }
        Err(error) => {
            cx.global_mut::<AppWindows>().deleting_editors.remove(key);
            Err(tr::dialog::delete_recording::close_failed(error))
        }
    }
}

async fn close_editor_and_delete(
    key: PathBuf,
    handle: WindowHandle<EditorWindow>,
    cx: &mut gpui::AsyncApp,
) {
    let prepared = cx.update(|cx| {
        editor_deletion_allowed(&key, handle, cx)?;
        let ownership = cap_recording::upload_resume::UploadLock::acquire(&key)
            .map_err(tr::dialog::delete_recording::in_use)?;
        let instance = close_editor_for_deletion(&key, handle, cx)?;
        restore_after_editor_close(&key, cx);
        Ok::<_, String>((instance, ownership))
    });
    let (instance, ownership) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            platform::alert_dialog(tr::dialog::delete_recording::retained_title(), &error);
            return;
        }
    };
    let deleting = key.clone();
    let task = cx.update(|cx| {
        gpui_tokio::Tokio::spawn(cx, async move {
            delete_after_editor_cleanup(
                async move {
                    if let Some(instance) = instance {
                        release_editor_instance(instance).await;
                    }
                    drop(ownership);
                    Ok(())
                },
                crate::upload::queue::delete_recording(deleting),
            )
            .await
        })
    });
    let notice = cx
        .background_executor()
        .timer(std::time::Duration::from_secs(10));
    futures_util::pin_mut!(task, notice);
    let result = match futures_util::future::select(&mut task, &mut notice).await {
        futures_util::future::Either::Left((result, _)) => result,
        futures_util::future::Either::Right(_) => {
            platform::alert_dialog(
                tr::dialog::delete_recording::finishing_title(),
                tr::dialog::delete_recording::finishing_body(),
            );
            task.await
        }
    }
    .unwrap_or_else(|error| Err(tr::dialog::delete_recording::failed(error)));
    cx.update(|cx| {
        cx.global_mut::<AppWindows>().deleting_editors.remove(&key);
        refresh_library_after_delete(cx);
    });
    match result {
        Ok(()) => {
            tracing::info!(path = %key.display(), "deleted a recording after closing its editor")
        }
        Err(error) => {
            tracing::error!(path = %key.display(), %error, "recording deletion failed");
            platform::alert_dialog(tr::dialog::delete_recording::failed_title(), &error);
        }
    }
}

async fn delete_after_editor_cleanup(
    cleanup: impl Future<Output = Result<(), String>>,
    delete: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    cleanup.await?;
    delete.await
}

/// How long deleting from the editor waits for the editor's own tasks to let
/// go of its engine before it tries the delete anyway.
const EDITOR_RELEASE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Stops the editor engine and waits until nothing holds it. The transport
/// driver, the engine-stop drain and the waveform loader each own a clone and
/// drop it only after they notice the window is gone, and playback tasks own
/// the segment media. The decoders inside keep the clip's media files open
/// until the last clone is dropped, and Windows refuses to delete an open
/// file, so deleting straight after `dispose` failed with a sharing violation.
async fn release_editor_instance(instance: Arc<cap_editor::EditorInstance>) {
    for segment in instance.segment_medias.iter() {
        for audio in [&segment.audio, &segment.system_audio] {
            if let Err(error) = audio.get().await {
                tracing::debug!(%error, "audio reader settled with an error before deletion");
            }
        }
    }
    instance.dispose().await;
    let engine = Arc::downgrade(&instance);
    let media = Arc::downgrade(&instance.segment_medias);
    drop(instance);
    let deadline = tokio::time::Instant::now() + EDITOR_RELEASE_TIMEOUT;
    while engine.strong_count() > 0 || media.strong_count() > 0 {
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                engine = engine.strong_count(),
                media = media.strong_count(),
                "the editor engine is still held; deleting anyway"
            );
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// `addExistingRecordingToEditor` ends with `EditorInstances::remove(window)`
/// and the sidebar reloads the webview (`ClipsSidebar.tsx:513-517`,
/// `import.rs:1892`): the same bundle, re-read from disk. The native
/// spelling: tear this editor window down -- discarding its pending config
/// write, which is older than what the import just wrote -- and open a fresh
/// one on the same path. The registry entry goes first so `open_editor` does
/// not just refocus the dying window, and the main window never flashes in
/// between.
pub fn reload_editor(project_path: &Path, cx: &mut App) {
    let key = editor_key(project_path);
    if cx.global::<AppWindows>().deleting_editors.contains(&key) {
        return;
    }
    crate::library::release_fresh_blank(&key, cx);
    let handle = {
        let editors = &mut cx.global_mut::<AppWindows>().editors;
        let index = editors.iter().position(|(path, _)| path == &key);
        index.map(|index| editors.remove(index).1)
    };
    let transform = handle.and_then(|handle| {
        handle
            .update(cx, |view, _window, _cx| view.timeline_transform())
            .ok()
    });

    if let Some(handle) = handle {
        if let Ok(pending) = handle.update(cx, |view, _window, _cx| view.pending_save()) {
            pending.borrow_mut().discard();
        }
        let instance = handle
            .update(cx, |view, _window, _cx| view.take_instance())
            .ok()
            .flatten();
        if let Some(instance) = instance {
            gpui_tokio::Tokio::spawn(cx, async move { instance.dispose().await }).detach();
        }
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }

    tracing::info!(path = %key.display(), "reloading editor after import");
    open_editor(key.clone(), cx);
    if let Some(transform) = transform
        && let Some(handle) = editor_window_handle(&key, cx)
    {
        handle
            .update(cx, |view, _window, _cx| {
                view.restore_timeline_transform(transform)
            })
            .ok();
    }
}

/// `editor_window_for_path` (`src-tauri/src/windows.rs:3699-3706`): the live
/// editor window for a `.cap` bundle, by the same path identity the registry
/// keys on.
fn editor_window_handle(project_path: &Path, cx: &App) -> Option<WindowHandle<EditorWindow>> {
    let key = editor_key(project_path);
    cx.global::<AppWindows>()
        .editors
        .iter()
        .find(|(path, _)| path == &key)
        .map(|(_, handle)| *handle)
}

/// `hideEditorForPicker` (`ClipsSidebar.tsx:337-341`) --
/// `getCurrentWindow().hide()` on the editor, with the same detached-task rule
/// every other native show/hide in this file follows.
fn hide_editor_window(project_path: &Path, cx: &mut App) {
    let Some(handle) = editor_window_handle(project_path, cx) else {
        return;
    };
    let native = handle
        .update(cx, |_, window, cx| {
            #[cfg(not(target_os = "linux"))]
            let _ = cx;
            // Linux has no native handle here: the window goes off screen
            // the way the main window does, so it stays out of the recording.
            #[cfg(target_os = "linux")]
            set_linux_editor_visible(project_path, window, false, cx);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            platform::hide_native(native);
            tracing::info!("editor window hidden for picker");
        }
        cx.update(crate::menus::schedule_dock_sync);
    })
    .detach();
}

/// How Linux takes the editor off screen for the picker and brings it back.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorVisibilityRoute {
    /// Wayland: hide the surface and keep the window, as the main window does.
    Retained,
    /// X11: map or unmap the window.
    X11,
    /// A Wayland window that cannot hide itself stays where it is.
    Unchanged,
}

#[cfg(target_os = "linux")]
fn editor_visibility_route(
    retained: bool,
    wayland_portal: bool,
    visible: bool,
) -> EditorVisibilityRoute {
    if retained {
        EditorVisibilityRoute::Retained
    } else if visible || !wayland_portal {
        EditorVisibilityRoute::X11
    } else {
        EditorVisibilityRoute::Unchanged
    }
}

/// The gpui fork's error for a window closed before it acknowledged a
/// retained visibility request.
#[cfg(target_os = "linux")]
const VISIBILITY_WINDOW_CLOSED: &str = "Window closed during visibility transition";

/// A clip recorded from the picker reloads the editor, which closes the old
/// window while it comes back. That is only fine when a new editor window
/// for the same project took its place; every other error is reported.
#[cfg(target_os = "linux")]
fn editor_window_replaced(error: &str, replaced: bool) -> bool {
    error == VISIBILITY_WINDOW_CLOSED && replaced
}

/// [`observe_visibility`] for an editor window, which a reload can replace.
#[cfg(target_os = "linux")]
fn observe_editor_visibility<F, E>(
    receipt: F,
    visible: bool,
    project_path: PathBuf,
    previous: gpui::AnyWindowHandle,
    cx: &mut App,
) where
    F: std::future::Future<Output = Result<anyhow::Result<(u64, bool)>, E>> + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    let task = gpui_tokio::Tokio::spawn(cx, async move {
        let (_, acknowledged) =
            tokio::time::timeout(std::time::Duration::from_secs(3), receipt).await???;
        anyhow::ensure!(
            acknowledged == visible,
            "Unexpected retained visibility acknowledgement"
        );
        Ok::<_, anyhow::Error>(())
    });
    cx.spawn(async move |cx| {
        let Err(error) = task
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result.map_err(|error| error.to_string()))
        else {
            return;
        };
        if error == VISIBILITY_SUPERSEDED {
            tracing::debug!(visible, "editor window visibility request superseded");
            return;
        }
        let replaced = cx.update(|cx| {
            editor_window_handle(&project_path, cx)
                .is_some_and(|handle| gpui::AnyWindowHandle::from(handle) != previous)
        });
        if editor_window_replaced(&error, replaced) {
            tracing::info!(visible, "editor window replaced while it was coming back");
            return;
        }
        tracing::error!(%error, visible, "Could not restore retained window visibility");
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn set_linux_editor_visible(
    project_path: &Path,
    window: &mut gpui::Window,
    visible: bool,
    cx: &mut App,
) {
    match editor_visibility_route(
        window.retained_visibility().is_some(),
        cap_recording::screenshot::uses_wayland_portal(),
        visible,
    ) {
        EditorVisibilityRoute::Retained => match window.set_retained_visibility(visible) {
            Ok(receipt) => {
                let previous = window.window_handle();
                observe_editor_visibility(receipt, visible, project_path.to_path_buf(), previous, cx);
                if visible {
                    tracing::info!("editor window shown");
                } else {
                    tracing::info!("editor window hidden for picker");
                }
            }
            Err(error) => tracing::warn!(%error, visible, "could not set the editor window visibility"),
        },
        EditorVisibilityRoute::X11 => match platform::set_x11_window_visible(window, visible) {
            Ok(()) if !visible => tracing::info!("editor window hidden for picker"),
            Ok(()) => {}
            Err(error) if visible => tracing::warn!(%error, "could not show the X11 editor window"),
            Err(error) => tracing::warn!(%error, "could not hide the X11 editor window"),
        },
        EditorVisibilityRoute::Unchanged => {}
    }
}

/// The `unminimize()/show()/set_focus()` triple both Tauri finish paths run on
/// the target editor (`src-tauri/src/recording.rs:3231-3237, 3268-3274`) --
/// `makeKeyAndOrderFront:` covers all three here, plus the display-link kick
/// every reshow in this app needs.
#[cfg(target_os = "linux")]
fn reveal_editor_window(project_path: &Path, activation_token: Option<String>, cx: &mut App) {
    let Some(handle) = editor_window_handle(project_path, cx) else {
        return;
    };
    let native = handle
        .update(cx, |_, window, cx| {
            // Showing a window already on screen changes nothing.
            set_linux_editor_visible(project_path, window, true, cx);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            platform::show_native(native);
        }
        cx.update(|cx| {
            cx.activate(true);
            if let Some(token) = activation_token {
                raise_window_with_token(handle.into(), token, cx);
            } else {
                handle
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            }
            handle
                .update(cx, |_, window, cx| {
                    platform::kick_display_link(window);
                    cx.notify();
                    window.refresh();
                })
                .ok();
            crate::menus::schedule_dock_sync(cx);
        });
    })
    .detach();
}

#[cfg(not(target_os = "linux"))]
fn reveal_editor_window(
    project_path: &Path,
    _activation_token: Option<String>,
    cx: &mut App,
) {
    let Some(handle) = editor_window_handle(project_path, cx) else {
        return;
    };
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            platform::show_native(native);
        }
        cx.update(|cx| {
            cx.activate(true);
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    platform::kick_display_link(window);
                    cx.notify();
                    window.refresh();
                })
                .ok();
            crate::menus::schedule_dock_sync(cx);
        });
    })
    .detach();
}

/// `editor_window.set_content_protected(...)` around a recording
/// (`src-tauri/src/recording.rs:1775-1780`), released with the same
/// end-of-recording timing as [`set_teleprompter_content_protection`] and for
/// the same reason: a permanently excluded window is invisible on
/// capture-based displays.
fn set_editor_content_protection(project_path: &Path, hidden: bool, cx: &mut App) {
    let Some(handle) = editor_window_handle(project_path, cx) else {
        return;
    };
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    cx.spawn(async move |_| {
        if let Some(native) = &native {
            let sharing = platform::set_window_capture_hidden(native, hidden);
            tracing::info!(hidden, sharing, "editor content protection");
        }
    })
    .detach();
}

/// A recording that carried an editor target came to rest --
/// `apply_post_studio_editor_behaviour`'s editor arm plus the cancelled/failed
/// fallback (`src-tauri/src/recording.rs:3225-3287`), fused because the gpui
/// session observer is the one place both outcomes land.
///
/// * Clean studio stop (`recording` is `Some`): reveal the target editor and
///   hand it the finished bundle -- the native spelling of the
///   `EditorRecordingAdded` event whose editor-side listener runs
///   `addExistingRecordingToEditor` + `deleteRecordingDirectory` + reload
///   (`Editor.tsx:312-335`).
/// * Cancelled, deleted or failed (`None`): just reveal the editor, exactly
///   what the stop-cleanup fallback does.
/// * Editor window already closed: the Tauri event fires into a torn-down
///   webview and the capture stays in the library as its own project; same
///   here, except the main window is reshown (rescanning Recents on the way,
///   so the orphaned capture is visible) rather than left suppressed -- over
///   there the window merely stays minimized, here it was hidden outright and
///   leaving it hidden would leave the app with no window at all.
fn editor_recording_finished(editor_path: PathBuf, recording: Option<PathBuf>, cx: &mut App) {
    cx.global_mut::<AppWindows>().editor_hidden_for_picker = None;
    cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _, cx| {
        view.cancel_deep_link_start();
        view.clear_target(cx);
        cx.notify();
    })
    .ok();
    set_editor_content_protection(&editor_path, false, cx);

    let Some(handle) = editor_window_handle(&editor_path, cx) else {
        tracing::warn!(
            editor = %editor_path.display(),
            recording = ?recording.as_ref().map(|path| path.display().to_string()),
            "editor recording finished but its editor window is gone; \
             the capture stays in the library"
        );
        show_main_window(cx);
        return;
    };

    reveal_editor_window(&editor_path, None, cx);

    if let Some(recording_dir) = recording {
        handle
            .update(cx, |view, window, cx| {
                view.append_recorded_clip(recording_dir, window, cx)
            })
            .ok();
    }
}

/// An editor-flow start that never reached the session (the pre-flight bails
/// in `start_recording_with_target`): put everything back the way a cancelled
/// picker would -- target cleared, editor revealed. Without this the editor
/// would stay hidden forever, since no phase transition is coming.
pub fn abort_editor_recording_flow(cx: &mut App) {
    let session = RecordingSession::global(cx);
    if session.read(cx).phase != Phase::Idle || session.read(cx).editor_recording_target().is_none()
    {
        return;
    }
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _, _| view.cancel_deep_link_start())
        .ok();
    let Some(editor_path) = session.update(cx, |session, cx| {
        let target = session.take_editor_recording_target();
        cx.notify();
        target
    }) else {
        return;
    };
    restore_arranged_windows(cx);
    close_target_overlays(cx);
    cx.global_mut::<AppWindows>().editor_hidden_for_picker = None;
    cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _, cx| {
        view.cancel_deep_link_start();
        view.clear_target(cx);
        cx.notify();
    })
    .ok();
    hide_main_window(cx);
    tracing::info!(path = %editor_path.display(), "editor recording flow aborted before start");
    if let Some(handle) = editor_window_handle(&editor_path, cx) {
        hide_main_and_park_camera_preview(cx);
        handle
            .update(cx, |view, _, cx| view.editor_picker_dismissed(cx))
            .ok();
        reveal_editor_window(&editor_path, None, cx);
    } else {
        show_main_window(cx);
    }
}

/// The "Record …" shortcuts and the tray's Record Display / Record Window /
/// Record Area: the picker records, in the saved mode or Studio when that is
/// Screenshot, and the saved mode stays as it is.
///
/// `crate::open_target_picker(&app, RecordingTargetMode::*)` over there, which
/// sets the target mode on the main window and opens the overlays; here the
/// main window owns that state, so it is armed there, as its tiles arm it.
pub fn arm_record_picker(kind: TargetType, cx: &mut App) {
    crate::scrolling_capture::disarm_picker();
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _window, cx| {
        let mode = view.mode().for_recording();
        view.arm_overlay_for(kind, mode, cx)
    })
    .ok();
}

pub fn arm_picker(kind: TargetType, mode: Mode, cx: &mut App) {
    crate::scrolling_capture::disarm_picker();
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _window, cx| view.arm_overlay_for(kind, mode, cx))
        .ok();
}

/// The "Screenshot …" shortcuts and tray items that need a picker: it takes
/// a screenshot, and the saved mode stays as it is.
pub fn arm_screenshot_picker(kind: TargetType, cx: &mut App) {
    crate::scrolling_capture::disarm_picker();
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _window, cx| {
        view.arm_overlay_for(kind, Mode::Screenshot, cx)
    })
    .ok();
}

#[cfg(target_os = "macos")]
pub(crate) fn camera_window_id(cx: &mut App) -> Option<scap_targets::WindowId> {
    camera_window_number(cx).and_then(|number| number.to_string().parse().ok())
}

pub(crate) fn camera_window_open(cx: &App) -> bool {
    cx.global::<AppWindows>().camera.is_some()
}

pub(crate) fn camera_preview_shown(cx: &App) -> bool {
    let windows = cx.global::<AppWindows>();
    windows.camera.is_some() && !windows.camera_preview_hidden
}

/// The bar's "Show camera preview". Hides and shows the bubble in place;
/// Linux has no native hide for it, so there it closes and reopens.
pub(crate) fn set_camera_preview_shown(shown: bool, cx: &mut App) {
    let Some(handle) = cx.global::<AppWindows>().camera else {
        if shown {
            open_camera_window(cx);
            // A bubble that could not open yet (a clean capture still holds
            // it) stays hidden, so the next reopen tries again.
            if cx.global::<AppWindows>().camera.is_some() {
                cx.global_mut::<AppWindows>().camera_preview_hidden = false;
            }
        }
        return;
    };
    #[cfg(target_os = "linux")]
    {
        let _ = handle;
        if !shown {
            close_camera_window(cx);
            // Closing clears the flag; keep the choice so the end of the
            // recording reopens the preview, as the other platforms do.
            cx.global_mut::<AppWindows>().camera_preview_hidden = true;
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        if cx.global::<AppWindows>().camera_preview_hidden != shown {
            return;
        }
        cx.global_mut::<AppWindows>().camera_preview_hidden = !shown;
        let native = handle
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten();
        if let Some(native) = native {
            cx.spawn(async move |_| {
                if shown {
                    platform::order_front_native(&native);
                } else {
                    platform::hide_native(&native);
                }
            })
            .detach();
        }
    }
}

fn camera_window_number(cx: &mut App) -> Option<isize> {
    let handle = cx.global::<AppWindows>().camera?;
    handle
        .update(cx, |_, window, _| platform::window_number(window))
        .ok()
        .flatten()
}

fn window_logical_bounds_on_display(
    window: &scap_targets::Window,
) -> Option<scap_targets::bounds::LogicalBounds> {
    if let Some(display) = window.display()
        && let Some(display_bounds) = display.raw_handle().logical_bounds()
        && let Some(relative) = window.display_relative_logical_bounds()
    {
        return Some(scap_targets::bounds::LogicalBounds::new(
            scap_targets::bounds::LogicalPosition::new(
                display_bounds.position().x() + relative.position().x(),
                display_bounds.position().y() + relative.position().y(),
            ),
            relative.size(),
        ));
    }
    window.raw_handle().logical_bounds()
}

/// Where the bar goes, from `fake_window.rs`: centered under a window target
/// (48px up from its bottom edge), bottom-center of the recorded display
/// otherwise (120px up).
fn controls_origin(config: &StartConfig) -> (f64, f64) {
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;

    let width = CONTROLS_WIDTH as f64;
    let height = CONTROLS_HEIGHT as f64;

    if let ScreenCaptureTarget::Window { id } = &config.target
        && let Some(window) = scap_targets::Window::from_id(id)
        && let Some(bounds) = window_logical_bounds_on_display(&window)
    {
        let x = bounds.position().x() + (bounds.size().width() - width) / 2.;
        let y = bounds.position().y() + bounds.size().height() - height - TARGET_CONTROLS_OFFSET_Y;
        return (x, y);
    }

    let display = config
        .target
        .display()
        .or_else(scap_targets::Display::get_containing_cursor)
        .unwrap_or_else(scap_targets::Display::primary);

    match display.raw_handle().logical_bounds() {
        Some(bounds) => (
            bounds.position().x() + (bounds.size().width() - width) / 2.,
            bounds.position().y() + bounds.size().height() - height - CONTROLS_BOTTOM_OFFSET,
        ),
        None => (0., 0.),
    }
}

/// Grow the bar's window upward to `height` to make room for what sits above
/// the bar (an issue, the drawing tools, the settings panel), or shrink it
/// back, leaving the bar where it is. `setFrame` re-enters gpui, so call this
/// from a task.
pub(crate) fn fit_controls(native: &platform::NativeWindow, height: f32, scale: f32) {
    let height = f64::from(height);
    let (x, y, width, current) = platform::window_frame(native);
    if width <= 0. {
        return;
    }
    // AppKit frames have a bottom-left origin: a new height keeps the bottom.
    #[cfg(target_os = "macos")]
    {
        let _ = (current, scale);
        platform::set_window_frame(native, x, y, width, height);
    }
    // Windows frames are physical pixels from the top-left.
    #[cfg(windows)]
    {
        let height = height * f64::from(scale);
        platform::set_window_frame(native, x, y + current - height, width, height);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = (native, x, y, current, height, scale);
}

/// Open the bar. Returns the native window number for capture exclusion.
fn open_controls(
    config: &StartConfig,
    session: Entity<RecordingSession>,
    cx: &mut App,
) -> Option<scap_targets::WindowId> {
    #[cfg(target_os = "linux")]
    if clean_capture_active(cx) {
        return None;
    }
    let (x, y) = controls_origin(config);
    let height = if CONTROLS_FIT_TO_ISSUE {
        CONTROLS_BAR_HEIGHT
    } else {
        CONTROLS_HEIGHT
    };
    let bounds = Bounds {
        origin: point(px(x as f32), px(y as f32 + CONTROLS_HEIGHT - height)),
        size: size(px(CONTROLS_WIDTH), px(height)),
    };
    let display = config
        .target
        .display()
        .or_else(scap_targets::Display::get_containing_cursor)
        .or_else(|| Some(scap_targets::Display::primary()));
    let display_id = gpui_display_id(display.as_ref(), cx);
    #[cfg(target_os = "linux")]
    let visible = visible_controls_window(height, cx);
    #[cfg(target_os = "linux")]
    let (bounds, display_id) = match &visible {
        Some(visible) => (visible.bounds, visible.display_id),
        None => (
            display_work_area(display.as_ref(), cx)
                .map(|available| fit_window_bounds(bounds, inset_work_area(available)))
                .unwrap_or(bounds),
            display_id,
        ),
    };
    #[cfg(not(target_os = "linux"))]
    let bounds = display_work_area(display.as_ref(), cx)
        .map(|available| fit_window_bounds(bounds, inset_work_area(available)))
        .unwrap_or(bounds);
    let has_microphone = config.microphone.is_some();

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(floating::app_id(cx).unwrap_or_else(|| app_id().into())),
            // A desktop that decorates windows itself (KWin) would frame the
            // bar with a title bar, and keep drawing it while the bar is off
            // screen for a screenshot.
            #[cfg(target_os = "linux")]
            window_decorations: Some(gpui::WindowDecorations::Client),
            #[cfg(not(target_os = "linux"))]
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            #[cfg(target_os = "linux")]
            window_bounds: Some(
                if visible.as_ref().is_some_and(|visible| visible.pin_to_output) {
                    WindowBounds::Fullscreen(bounds)
                } else {
                    WindowBounds::Windowed(bounds)
                },
            ),
            display_id,
            // No titlebar at all: with one, the panel still draws standard
            // window buttons floating in the transparent top of the window.
            titlebar: None,
            // Non-activating panel: clickable without pulling focus from the
            // app being recorded -- the tauri_nspanel behavior.
            #[cfg(not(target_os = "linux"))]
            kind: WindowKind::PopUp,
            #[cfg(target_os = "linux")]
            kind: visible
                .as_ref()
                .and_then(|visible| visible.kind.clone())
                .unwrap_or(WindowKind::PopUp),
            focus: false,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| ControlsWindow::new(session, has_microphone, window, cx)),
    );
    #[cfg(target_os = "linux")]
    if let Ok(handle) = &handle
        && cx
            .global::<AppWindows>()
            .visible_capture
            .as_ref()
            .is_some_and(|visible| visible.desktop == crate::linux_controls_place::Desktop::Placed)
    {
        watch_placed_controls(*handle, display_id, cx);
    }

    match handle {
        Ok(handle) => {
            cx.global_mut::<AppWindows>().controls = Some(handle);
            // Panel treatment AFTER open_window returns: inside the builder
            // closure the platform window is not finished and gpui's own
            // PopUp setup would override the level.
            let (number, native) = handle
                .update(cx, |_, window, _| {
                    platform::apply_panel_behavior(
                        window,
                        platform::PanelBehavior {
                            level: platform::recording_controls_level(),
                            join_all_spaces: true,
                            // `.shadow(false)` in the Tauri builder: the bar
                            // draws its own shadow-free card.
                            shadow: false,
                        },
                    );
                    // `order_front_regardless` in the Tauri flow: front without
                    // taking key status from the app being recorded.
                    platform::show_window_without_focus(window);
                    (
                        platform::window_number(window),
                        platform::native_window(window),
                    )
                })
                .ok()?;
            remove_popup_window_chrome(native, cx);
            crate::overlay_backdrop::exclude_controls_from_grabs(
                number.and_then(|number| u32::try_from(number).ok()),
            );
            let number = number?;
            number.to_string().parse().ok()
        }
        Err(error) => {
            tracing::error!("recording controls window failed to open: {error:#}");
            None
        }
    }
}

/// Hide the pickers before a screenshot grab, the way `take_screenshot` hides
/// TargetSelectOverlay / CaptureArea / ModeSelect (`recording.rs:2876-2895`):
/// an overlay still on screen would be in the shot. Returns whether anything
/// was up -- the caller's cue to wait the same 150ms the Tauri command waits.
pub fn prepare_for_screenshot_capture(cx: &mut App) -> bool {
    let overlay_was_visible = hide_cards_for_screenshot(cx);
    hide_target_for_screenshot(cx) || overlay_was_visible
}

pub(crate) fn hide_target_for_screenshot(cx: &mut App) -> bool {
    if cx.global::<AppWindows>().overlays.is_empty() {
        hide_main_for_pickerless_capture(cx)
    } else {
        close_picker_for_screenshot(cx)
    }
}

pub fn hide_cards_for_screenshot(cx: &mut App) -> bool {
    CaptureTurn::advance(cx);
    // Recent closes when a new capture starts, so it is never in the shot.
    let history_was_open = crate::capture_history::close_now(cx);
    let overlay_was_visible =
        crate::recordings_overlay::hide_for(crate::recordings_overlay::Capture::Screenshot, cx)
            || history_was_open;
    // Where captures leave the cards out on their own they stay up: nothing
    // to take down and nothing to wait for.
    if crate::screenshot_card::stays_out_of_captures(cx) {
        overlay_was_visible
    } else {
        crate::screenshot_card::hide_for(crate::screenshot_card::Capture::Screenshot, cx)
            || overlay_was_visible
    }
}

fn close_picker_for_screenshot(cx: &mut App) -> bool {
    if cx.global::<AppWindows>().overlays.is_empty() {
        return false;
    }
    hand_off_picker(cx);
    true
}

fn hand_off_picker(cx: &mut App) {
    // The screenshot branch of `onRecordingStart` nulls the saved camera bounds
    // just like the recording branch does, so a parked bubble stays parked.
    release_camera_park(cx);
    keep_arranged_windows(cx);
    close_target_overlays(cx);
    // The picker's capture is handed off, so its command's mode is spent. Not
    // when the PNG lands: a picker opened while it is written keeps its own.
    let main = cx.global::<AppWindows>().main;
    main.update(cx, |view, _window, cx| view.end_capture_mode(cx))
        .ok();
}

/// The longest a held picker waits for the copy before it closes anyway.
const HELD_PICKER_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Wayland: only a focused app may set the clipboard, and Cap is focused
/// through its picker, so a screenshot that is copied keeps its emptied
/// picker windows up until the copy is written. The picker is handed off as
/// it would be closed, so a new one can open meanwhile; the windows go with
/// this capture to `screenshot_finished`, which closes only them.
#[cfg(target_os = "linux")]
pub fn hold_picker_for_copy(cx: &mut App) -> Vec<WindowHandle<OverlayWindow>> {
    hide_cards_for_screenshot(cx);
    let held: Vec<_> = std::mem::take(&mut cx.global_mut::<AppWindows>().overlays)
        .into_iter()
        .map(|(_, handle)| handle)
        .collect();
    hand_off_picker(cx);
    tracing::info!(
        windows = held.len(),
        "picker held until the screenshot is copied"
    );
    held
}

/// How long the overlays get to show their empty frame before a screenshot
/// stops waiting for them. A compositor that is drawing them asks for the two
/// frames this takes within a few refreshes.
#[cfg(target_os = "linux")]
const OVERLAY_EMPTY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// Wayland: has every picker overlay draw nothing, and resolves once the
/// compositor has shown them all empty, or did not in time. `None` when no
/// overlay is up.
#[cfg(target_os = "linux")]
pub fn empty_overlays_for_screenshot(cx: &mut App) -> Option<impl Future<Output = ()> + use<>> {
    let overlays: Vec<_> = cx
        .global::<AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| *handle)
        .collect();
    let recordings = crate::recordings_overlay::empty_for_screenshot(cx);
    let cards = crate::screenshot_card::empty_for_screenshot(cx);
    if overlays.is_empty() && recordings.is_none() && cards.is_empty() {
        return None;
    }
    let mut shown: Vec<_> = recordings.into_iter().chain(cards).collect();
    for handle in overlays {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let scheduled = handle.update(cx, |view, window, cx| {
            view.empty_for_capture(cx);
            if crate::capture_overlay::leave_fullscreen_for_copy() && window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            // The next frame draws the empty overlay. The compositor asks for
            // the one after it once it has put that frame on screen.
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| {
                    let _ = sender.send(());
                });
            });
        });
        if scheduled.is_ok() {
            shown.push(receiver);
        }
    }
    let waited = gpui_tokio::Tokio::spawn(cx, async move {
        tokio::time::timeout(OVERLAY_EMPTY_TIMEOUT, async move {
            for receiver in shown {
                if receiver.await.is_err() {
                    return false;
                }
            }
            true
        })
        .await
        .unwrap_or(false)
    });
    let started = std::time::Instant::now();
    Some(async move {
        if waited.await.unwrap_or(false) {
            tracing::info!(
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                "picker overlays emptied for the screenshot"
            );
        } else {
            tracing::warn!("the picker overlays did not show an empty frame in time");
        }
    })
}

/// A screenshot finished (`Some` PNG path) or failed (`None`): refresh every
/// surface that lists screenshots -- the `NewScreenshotAdded` listeners in
/// the Tauri app -- and open the screenshot editor on the new bundle, the
/// `automationShouldOpenScreenshotEditor` default. A failure reveals the main
/// window if the picker had hidden it, since nothing else will. A capture an
/// automation rule can delete gets no recordings overlay card.
pub(crate) fn screenshot_finished(
    delivery: crate::screenshot::Delivery,
    editor_choice: Option<bool>,
    rule_deletes: bool,
    after_capture: Option<crate::screenshot_entry::AfterCapture>,
    options: crate::capture_overlay::CaptureOptions,
    held_picker: Vec<WindowHandle<OverlayWindow>>,
    cx: &mut App,
) {
    tracing::info!(
        copy_to_clipboard = options.copy_to_clipboard,
        skip_preset = options.skip_preset,
        "screenshot finished"
    );
    let current = delivery.turn.is_none_or(|turn| turn.is_current(cx));
    if current {
        crate::pinned_screenshots::release_chrome_after_capture(cx);
        captures_taken_over(cx);
        take_picker_cleared_history(cx);
    }
    // A "Capture Area & ..." shortcut adds its action to the after-capture
    // settings for this one capture.
    let mut card_settings = crate::screenshot_card::settings::Settings::load();
    if let Some(after) = after_capture {
        card_settings.after = after.card_actions(card_settings.after);
    }
    // ⌃ held as the screenshot was taken: copy it whatever the after-capture
    // setting says.
    let copies = card_settings.after.copy || options.copy_to_clipboard;
    let held_picker: Vec<gpui::AnyWindowHandle> = held_picker.into_iter().map(Into::into).collect();
    let picker_held = !held_picker.is_empty();
    let crate::screenshot::Delivery {
        png: captured,
        arrival,
        copy_turn,
        ..
    } = delivery;
    if !picker_held && current {
        crate::screenshot_card::show_after(crate::screenshot_card::Capture::Screenshot, cx);
    }
    let main_still_away = !current || pickerless_capture_finished(cx);
    if current && crate::screenshot_canvas::combine::claim_capture(captured.as_deref(), cx) {
        if picker_held {
            release_held_picker(held_picker, cx);
        }
        return;
    }
    let Some(png) = captured else {
        if picker_held {
            release_held_picker(held_picker, cx);
        }
        if current {
            crate::recordings_overlay::screenshot_captured(None, cx);
        }
        if main_still_away {
            return;
        }
        let hidden = std::mem::take(&mut cx.global_mut::<AppWindows>().main_hidden_for_picker);
        if hidden && RecordingSession::global(cx).read(cx).phase == Phase::Idle {
            show_main_window(cx);
        }
        return;
    };

    if picker_held && copies {
        // Wayland: the copy is written first, while the held picker keeps Cap
        // focused; a card or window opening now would take the focus. The
        // picker closes once it is written, or after the limit so a stalled
        // copy never leaves it over the desktop, and the capture carries on.
        let bundle = png.parent().map_or_else(|| png.clone(), Path::to_path_buf);
        cx.spawn(async move |cx| {
            // A window just opened gets the keyboard a frame or two after the
            // desktop shows it; a held picker has it already.
            for _ in 0..30 {
                let focused = cx.update(|cx| {
                    held_picker.iter().any(|handle| {
                        handle
                            .update(cx, |_, window, _| window.is_window_active())
                            .unwrap_or(false)
                    })
                });
                if focused {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
            }
            let copied = cx.update(|cx| {
                crate::screenshot_output::copy_after_capture(
                    bundle,
                    copy_turn,
                    current && !rule_deletes,
                    cx,
                )
            });
            let limit = cx.background_executor().timer(HELD_PICKER_LIMIT);
            let mut copied = std::pin::pin!(copied);
            let written =
                match futures_util::future::select(copied.as_mut(), std::pin::pin!(limit)).await {
                    futures_util::future::Either::Left((result, _)) => Some(result),
                    futures_util::future::Either::Right(_) => {
                        tracing::warn!("the held picker closes before the copy finished");
                        None
                    }
                };
            let _ = cx.update(|cx| {
                release_held_picker(held_picker, cx);
                screenshot_landed(
                    (png, arrival),
                    card_settings,
                    after_capture,
                    editor_choice,
                    rule_deletes,
                    None,
                    main_still_away,
                    current,
                    cx,
                );
            });
            let result = match written {
                Some(result) => result,
                None => copied.await,
            };
            if let Err(error) = result {
                tracing::error!("copying the screenshot to the clipboard failed: {error}");
            }
        })
        .detach();
        return;
    }
    if picker_held {
        release_held_picker(held_picker, cx);
    }
    screenshot_landed(
        (png, arrival),
        card_settings,
        after_capture,
        editor_choice,
        rule_deletes,
        copies.then_some(copy_turn),
        main_still_away,
        current,
        cx,
    );
}

/// This capture's held windows go, and the cards they hid come back.
fn release_held_picker(held: Vec<gpui::AnyWindowHandle>, cx: &mut App) {
    tracing::info!(windows = held.len(), "held windows close after the copy");
    for handle in held {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    crate::screenshot_card::show_after(crate::screenshot_card::Capture::Screenshot, cx);
}

/// The rest of [`screenshot_finished`] once the screenshot has landed: the
/// lists refresh, the card and the editor open, and `copy_turn` requests a copy.
/// `main_still_away`: a picker-less capture keeps the main window away.
#[allow(clippy::too_many_arguments)]
fn screenshot_landed(
    (png, arrival): (PathBuf, crate::screenshot_card::Arrival),
    card_settings: crate::screenshot_card::settings::Settings,
    after_capture: Option<crate::screenshot_entry::AfterCapture>,
    editor_choice: Option<bool>,
    rule_deletes: bool,
    copy_turn: Option<CaptureTurn>,
    main_still_away: bool,
    current: bool,
    cx: &mut App,
) {
    // First, so the clipboard does not wait on the card and the other
    // follow-up work below.
    if let Some(turn) = copy_turn {
        let bundle = png.parent().map_or_else(|| png.clone(), Path::to_path_buf);
        let copied = crate::screenshot_output::copy_after_capture(
            bundle,
            turn,
            current && !rule_deletes,
            cx,
        );
        cx.spawn(async move |_| {
            if let Err(error) = copied.await {
                tracing::error!("copying the screenshot to the clipboard failed: {error}");
            }
        })
        .detach();
    }
    // With its own card on, a screenshot no longer joins the Studio stack,
    // and a "Screenshot an area and ..." shortcut does only its one thing.
    let studio_card = !rule_deletes && !card_settings.after.show_card && after_capture.is_none();
    if current {
        crate::recordings_overlay::screenshot_captured(studio_card.then_some(png.as_path()), cx);
    }
    if !rule_deletes {
        crate::pinned_screenshots::remember_screenshot(&png, cx);
    }
    crate::tray::refresh_previous(cx);
    crate::library_window::refresh(cx);
    let Some(windows) = cx.try_global::<AppWindows>() else {
        return;
    };
    let (settings, main) = (windows.settings, windows.main);
    if let Some(settings) = settings {
        settings
            .update(cx, |view, window, cx| view.refresh_screenshots(window, cx))
            .ok();
    }
    main.update(cx, |view, window, cx| view.refresh_open_library(window, cx))
        .ok();

    let editor_choice = editor_choice.filter(|_| after_capture.is_none());
    if let Some(after) = after_capture {
        crate::screenshot_entry::after_capture_extras(after, &png, cx);
    }
    if !rule_deletes {
        crate::screenshot_card::captured(&png, &card_settings, arrival, cx);
    }

    if editor_choice.unwrap_or(card_settings.after.open_editor) {
        // An image too tall for the editor opens in the system viewer, which
        // never brings the main window back, so that case falls through to
        // the copy-or-save rule below.
        let oversized = screenshot_editor::resolve_bundle(&png)
            .and_then(|bundle| crate::scrolling_capture::too_large_for_editor(&bundle))
            .is_some();
        if !oversized {
            // The editor owns the foreground now, the way a stopped studio
            // recording hands off to the video editor;
            // `screenshot_editor_closed` brings the main window back.
            cx.global_mut::<AppWindows>().main_hidden_for_picker = false;
            open_screenshot_editor_without_done(png, cx);
            return;
        }
        open_screenshot_editor_without_done(png.clone(), cx);
    }

    // Copy or save only: put the main window back only if it was actually on
    // screen before the picker hid it, so a shortcut pressed from another app
    // leaves that app in front.
    if main_still_away {
        return;
    }
    let windows = cx.global_mut::<AppWindows>();
    let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
    let was_visible = std::mem::take(&mut windows.main_visible_before_picker);
    if hidden && was_visible && RecordingSession::global(cx).read(cx).phase == Phase::Idle {
        #[cfg(target_os = "linux")]
        if main_waits_for_cards(!rule_deletes && card_settings.after.show_card) {
            cx.set_global(MainAfterCards);
            tracing::info!("the main window comes back once the cards go");
            return;
        }
        show_main_window(cx);
    }
}

/// GNOME on Wayland: the main window comes back after a capture only once its
/// cards are gone. Mutter has no layer shell to keep the cards above it, and
/// gives a window mapped again the keyboard, which the app the capture was
/// taken from keeps instead.
#[cfg(target_os = "linux")]
struct MainAfterCards;

#[cfg(target_os = "linux")]
impl gpui::Global for MainAfterCards {}

#[cfg(target_os = "linux")]
fn main_waits_for_cards(card_shown: bool) -> bool {
    card_shown
        && cap_recording::screenshot::uses_wayland_portal()
        && crate::linux_portal_id::is_gnome_session()
}

/// The last card went: a main window held back for the cards comes back.
#[cfg(target_os = "linux")]
pub fn cards_gone(cx: &mut App) {
    if !cx.has_global::<MainAfterCards>() {
        return;
    }
    cx.remove_global::<MainAfterCards>();
    if RecordingSession::global(cx).read(cx).phase == Phase::Idle {
        tracing::info!("the cards are gone: the main window comes back");
        show_main_window(cx);
    }
}

/// An automation's Delete local files on a screenshot: refused while a
/// screenshot editor has the bundle open, and run here on the main thread so
/// no editor can open it between that check and the delete.
pub fn delete_screenshot_for_automation(bundle: &Path, cx: &mut App) -> Result<(), String> {
    let key = editor_key(bundle);
    if cx
        .global::<AppWindows>()
        .screenshot_editors
        .iter()
        .any(|(path, _)| editor_key(path) == key)
    {
        return Err(tr::dialog::delete_recording::open_in_editor().to_string());
    }
    crate::library::delete_screenshot(bundle)?;
    if let Some(settings) = cx.global::<AppWindows>().settings {
        settings
            .update(cx, |view, window, cx| view.refresh_screenshots(window, cx))
            .ok();
    }
    refresh_library_after_delete(cx);
    Ok(())
}

/// An automation's Apply preset: through the editor's own preset path when an
/// editor has the project open, since it would otherwise save its loaded
/// settings back over the file. An editor still loading the project answers
/// [`crate::automation::EDITOR_LOADING`] so the caller can wait for it.
pub fn apply_preset_for_automation(
    project: &Path,
    config: &serde_json::Value,
    cx: &mut App,
) -> Result<(), String> {
    let Some(handle) = editor_window_handle(project, cx) else {
        return crate::automation::write_preset(project, config);
    };
    handle
        .update(cx, |editor, window, cx| {
            if editor.instance.is_none() {
                return Err(crate::automation::EDITOR_LOADING.to_string());
            }
            editor.apply_preset_config(config, window, cx)
        })
        .map_err(|_| "The editor window closed before the preset was applied".to_string())?
}

/// Open (or focus) the screenshot editor for a bundle -- the
/// `ShowCapWindow::ScreenshotEditor` arm: 1240x800, min 800x600, centered,
/// reused per path. Accepts the PNG or the `.cap` directory.
///
/// Must be reached through `cx.defer` from anything inside an entity update:
/// opening a window paints it synchronously and would double-lease the caller.
pub fn open_screenshot_editor(path: PathBuf, cx: &mut App) {
    open_screenshot_editor_with(path, true, cx);
}

/// The editor straight after a capture or from a link: no card holds the
/// image, so it offers Save as without Done.
pub fn open_screenshot_editor_without_done(path: PathBuf, cx: &mut App) {
    open_screenshot_editor_with(path, false, cx);
}

fn open_screenshot_editor_with(path: PathBuf, done: bool, cx: &mut App) {
    #[cfg(target_os = "linux")]
    let deferred_path = path.clone();
    #[cfg(target_os = "linux")]
    if defer_window_request(cx, move |cx| {
        open_screenshot_editor_with(deferred_path.clone(), done, cx);
    }) {
        return;
    }
    let Some(bundle) = screenshot_editor::resolve_bundle(&path) else {
        tracing::error!(path = %path.display(), "not a screenshot bundle; not opening the editor");
        return;
    };
    if let Some(image) = crate::scrolling_capture::too_large_for_editor(&bundle) {
        crate::library::open_with_system(&image, cx);
        return;
    }
    let key = editor_key(&bundle);

    cx.add_recent_document(&bundle);

    // The app the user was in when the first editor opens gets focus back
    // when the last one closes.
    if cx.global::<AppWindows>().screenshot_editors.is_empty() {
        EDITOR_RETURN_APP.set(platform::frontmost_other_app());
    }

    if let Some(handle) = cx
        .global::<AppWindows>()
        .screenshot_editors
        .iter()
        .find(|(existing, _)| existing == &key)
        .map(|(_, handle)| *handle)
    {
        tracing::info!(
            path = %key.display(),
            "screenshot editor already open for this bundle; focusing it"
        );
        let native = handle
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten();
        cx.spawn(async move |cx| {
            if let Some(native) = &native {
                platform::show_native(native);
            }
            cx.update(|cx| bring_screenshot_editor_forward(handle, cx));
        })
        .detach();
        hide_main_window(cx);
        return;
    }

    if !OPENING_EDITORS.with(|opening| opening.borrow_mut().insert(key.clone())) {
        return;
    }
    let source = screenshot_editor::start_source_load(key.clone(), cx);
    cx.spawn(async move |cx| {
        let source = source.await;
        // A capture whose render is its own image opens with that image in
        // its first frame: no hidden window, no "Loading" frame.
        let primed = match &source {
            Ok(source) => {
                let prepared = screenshot_editor::first_frame_source(source);
                match prepared {
                    Some((rgba, size)) => cx
                        .background_executor()
                        .spawn(async move { screenshot_editor::first_frame_image(rgba, size) })
                        .await
                        .map(|image| (image, size)),
                    None => None,
                }
            }
            Err(_) => None,
        };
        cx.update(|cx| {
            OPENING_EDITORS.with(|opening| opening.borrow_mut().remove(&key));
            open_screenshot_editor_window(key, done, source, primed, cx);
        });
    })
    .detach();
}

thread_local! {
    /// Editors whose image is still being read, so a second open of the same
    /// capture in that time does not open a second window.
    static OPENING_EDITORS: std::cell::RefCell<std::collections::HashSet<PathBuf>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

fn open_screenshot_editor_window(
    key: PathBuf,
    done: bool,
    source: Result<screenshot_editor::LoadedSource, String>,
    primed: Option<(std::sync::Arc<gpui::RenderImage>, (u32, u32))>,
    cx: &mut App,
) {
    let primed_config = match (&primed, &source) {
        (Some(_), Ok(source)) => Some(source.config.clone()),
        _ => None,
    };
    let primed = primed.zip(primed_config);
    let is_primed = primed.is_some();
    let (bounds, display_id) = fitted_editor_placement(
        crate::screenshot_canvas::window::opening_size_for(&key).unwrap_or_else(|| {
            size(
                px(screenshot_editor::SCREENSHOT_EDITOR_WIDTH),
                px(screenshot_editor::SCREENSHOT_EDITOR_HEIGHT),
            )
        }),
        SCREENSHOT_EDITOR_TOP_SHARE,
        cx,
    );

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Cap Screenshot Editor".into()),
                appears_transparent: true,
                traffic_light_position: Some(screenshot_editor::TRAFFIC_LIGHTS),
            }),
            // The header drags the window itself, so a double-click on one of
            // its controls never zooms it.
            #[cfg(target_os = "macos")]
            app_owns_titlebar_drag: true,
            kind: WindowKind::Normal,
            focus: true,
            // macOS: a window without its image yet opens hidden, so it is
            // transparent before it is first on screen (shown below).
            show: is_primed || !cfg!(target_os = "macos"),
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(fitted_window_min_size(
                size(
                    px(screenshot_editor::SCREENSHOT_EDITOR_MIN_WIDTH),
                    px(screenshot_editor::SCREENSHOT_EDITOR_MIN_HEIGHT),
                ),
                bounds,
            )),
            ..Default::default()
        },
        {
            let key = key.clone();
            move |window, cx| {
                cx.new(|cx| {
                    let mut view = ScreenshotEditorWindow::new(key, window, cx);
                    if let Some(((image, size), config)) = primed {
                        view.prime_first_frame(image, size, config);
                    }
                    view
                })
            }
        },
    );

    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("screenshot editor window failed to open: {error:#}");
            return;
        }
    };

    cx.global_mut::<AppWindows>()
        .screenshot_editors
        .push((key.clone(), handle));
    crate::screenshot_canvas::stale_edit::editor_open(&key, true);
    let (native, hidden) = handle
        .update(cx, |view, window, cx| {
            view.canvas.save_in_place = done;
            let hidden = !is_primed
                && crate::screenshot_canvas::window::hide_until_first_frame(view, window, cx);
            platform::kick_display_link(window);
            tracing::info!(
                number = platform::window_number(window),
                path = %key.display(),
                "screenshot editor window opened"
            );
            (platform::native_window(window), hidden)
        })
        .unwrap_or((None, false));

    // A transparent editor puts the main window away as it shows.
    if !hidden {
        hide_main_window(cx);
    }
    // A global shortcut fires while another app is frontmost, and a window
    // opened by an inactive app lands behind that app's windows: the editor
    // only showed up once Cap was clicked. On macOS the window opened hidden
    // and is already transparent here; showing it re-enters gpui's window
    // callbacks, so it runs from a fresh runloop turn.
    cx.spawn(async move |cx| {
        if cfg!(target_os = "macos")
            && hidden
            && let Some(native) = &native
        {
            platform::show_native(native);
        }
        cx.update(|cx| bring_screenshot_editor_forward(handle, cx));
    })
    .detach();
    prewarm_shared_wgpu_device(cx);
    screenshot_editor::load_screenshot_project(source, handle, cx);
}

fn bring_screenshot_editor_forward(handle: WindowHandle<ScreenshotEditorWindow>, cx: &mut App) {
    cx.activate(true);
    handle
        .update(cx, |_, window, cx| {
            window.activate_window();
            platform::kick_display_link(window);
            cx.notify();
        })
        .ok();
}

/// The screenshot editor's Delete finished: drop the window (its pending
/// write is for a bundle that no longer exists), refresh every surface that
/// lists screenshots, and run the ordinary closed bookkeeping.
pub fn close_screenshot_editor_after_delete(bundle: &Path, cx: &mut App) {
    let key = editor_key(bundle);
    let handle = cx
        .global::<AppWindows>()
        .screenshot_editors
        .iter()
        .find(|(path, _)| path == &key)
        .map(|(_, handle)| *handle);
    if let Some(handle) = handle {
        if let Ok(pending) = handle.update(cx, |view, _window, _cx| view.pending_save()) {
            pending.borrow_mut().discard();
        }
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    screenshot_editor_closed(&key, cx);
    refresh_screenshot_surfaces(cx);
}

/// The key a screenshot editor opened from `path` (a `.cap` bundle or the
/// image inside it) is registered under. Taken before the bundle is deleted:
/// a deleted path no longer canonicalizes to that key.
pub(crate) fn screenshot_editor_key(path: &Path) -> Option<PathBuf> {
    screenshot_editor::resolve_bundle(path).map(|bundle| editor_key(&bundle))
}

/// A library list (Settings or the main window) deleted a screenshot. An
/// editor still open on it closes the way the editor's own Delete closes it,
/// so it stops saving into a folder that is gone, and every list of
/// screenshots refreshes, not only the one the Delete came from.
pub(crate) fn screenshot_deleted_from_library(key: Option<PathBuf>, cx: &mut App) {
    let open = key.filter(|key| {
        cx.global::<AppWindows>()
            .screenshot_editors
            .iter()
            .any(|(path, _)| path == key)
    });
    match open {
        Some(key) => close_screenshot_editor_after_delete(&key, cx),
        None => refresh_screenshot_surfaces(cx),
    }
}

/// Runs [`screenshot_deleted_from_library`] once a library delete finishes.
/// It goes through the app, not the window that started the delete, so it
/// still runs when that window (Settings, say) closed while the delete ran.
pub(crate) fn finish_library_screenshot_delete(key: Option<PathBuf>, cx: &gpui::AsyncApp) {
    cx.update(|cx| cx.defer(move |cx| screenshot_deleted_from_library(key, cx)));
}

#[cfg(test)]
thread_local! {
    pub(crate) static SCREENSHOT_SURFACE_REFRESHES: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

pub fn refresh_screenshot_surfaces(cx: &mut App) {
    #[cfg(test)]
    SCREENSHOT_SURFACE_REFRESHES.with(|count| count.set(count.get() + 1));
    crate::tray::refresh_previous(cx);
    crate::library_window::refresh(cx);
    let Some(windows) = cx.try_global::<AppWindows>() else {
        return;
    };
    let (settings, main) = (windows.settings, windows.main);
    if let Some(settings) = settings {
        settings
            .update(cx, |view, window, cx| view.refresh_screenshots(window, cx))
            .ok();
    }
    main.update(cx, |view, window, cx| view.refresh_open_library(window, cx))
        .ok();
}

/// A screenshot editor window is going away: flush its pending config write
/// and bring the main window back once the last editor of either kind closes
/// -- the same `Destroyed` arm `editor_closed` mirrors.
pub fn screenshot_editor_closed(bundle: &Path, cx: &mut App) {
    if !cx.has_global::<AppWindows>() {
        return;
    }
    let key = editor_key(bundle);
    let handle = {
        let editors = &mut cx.global_mut::<AppWindows>().screenshot_editors;
        let index = editors.iter().position(|(path, _)| path == &key);
        index.map(|index| editors.remove(index).1)
    };

    if let Some(handle) = handle
        && let Ok(pending) = handle.update(cx, |view, _window, _cx| view.pending_save())
    {
        pending.borrow_mut().flush();
    }
    crate::screenshot_canvas::stale_edit::editor_open(&key, false);

    let windows = cx.global::<AppWindows>();
    let editors_left = windows.editors.len() + windows.screenshot_editors.len();
    let settings_open = windows.settings.is_some();
    let main_closed_by_user = windows.main_closed_by_user;
    let main_hidden = windows.main_hidden_by_app;
    let keep_hidden = crate::store::GeneralSettings::load().keep_main_hidden_after_editor;
    tracing::info!(
        path = %key.display(),
        editors_left,
        settings_open,
        main_closed_by_user,
        keep_hidden,
        "screenshot editor window closed"
    );
    let idle = RecordingSession::global(cx).read(cx).phase == Phase::Idle;
    let return_app = focus_after_editor_close(
        windows.screenshot_editors.len(),
        settings_open,
        EDITOR_RETURN_APP.get(),
    );
    if windows.screenshot_editors.is_empty() {
        EDITOR_RETURN_APP.set(None);
    }
    if let Some(pid) = return_app {
        // After the main window's reveal below, from a fresh run-loop turn:
        // activating another app must not happen inside a gpui update.
        cx.spawn(async move |_| {
            platform::return_focus_to(pid);
        })
        .detach();
    }
    if reveal_main_after_editor_close(
        editors_left,
        settings_open,
        idle,
        main_closed_by_user,
        keep_hidden,
    ) {
        show_main_window(cx);
    } else {
        if main_kept_hidden_after_editor_close(
            editors_left,
            settings_open,
            idle,
            main_closed_by_user,
            keep_hidden,
            main_hidden,
        ) {
            park_idle_camera_preview(cx);
        }
        crate::menus::schedule_dock_sync(cx);
    }
}

pub fn refresh_library_after_delete(cx: &mut App) {
    crate::library_window::refresh(cx);
    let main = cx.global::<AppWindows>().main;
    let settings = cx.global::<AppWindows>().settings;
    main.update(cx, |view, window, cx| view.refresh_open_library(window, cx))
        .ok();
    if let Some(settings) = settings {
        settings
            .update(cx, |view, window, cx| view.refresh_recordings(window, cx))
            .ok();
    }
    crate::tray::refresh_previous(cx);
}

fn close_controls(session: &Entity<RecordingSession>, cx: &mut App) {
    crate::focus_border::close(cx);
    crate::overlay_backdrop::exclude_controls_from_grabs(None);
    if let Some(handle) = cx.global_mut::<AppWindows>().controls.take() {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    #[cfg(target_os = "linux")]
    end_visible_capture(cx);
    session.update(cx, |session, cx| session.set_controls_open(false, cx));
}

#[cfg(test)]
mod tests {
    #[gpui::test]
    fn choosing_settings_again_raises_the_open_window(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};

        use crate::settings_window::{Page, recording_action_tests::settings_fixture};

        let (_meetings, _fixture) =
            crate::meetings_ui::settings::tests::install(cx, Default::default());
        let settings = cx.open_window(size(px(600.), px(400.)), |window, cx| {
            settings_fixture(window, cx)
        });
        struct Other;
        impl gpui::Render for Other {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::Empty
            }
        }

        let other = cx.open_window(size(px(300.), px(200.)), |_, _| Other);
        cx.update(|cx| {
            other
                .update(cx, |_, window, _| window.activate_window())
                .unwrap();
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.active_window()), Some(other.into()));

        cx.update(|cx| super::raise_settings(settings, Page::General, cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.active_window()), Some(settings.into()));
    }

    #[gpui::test]
    fn only_the_latest_screenshot_can_resume_a_portal_or_overlay_wait(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            for newest_first in [false, true] {
                let old = super::CaptureTurn::begin_wait(cx);
                let new = super::CaptureTurn::begin_wait(cx);
                let mut resumed = Vec::new();
                let mut replies = [(old, 1), (new, 2)];
                if newest_first {
                    replies.reverse();
                }
                for (turn, id) in replies {
                    turn.resume(cx, |cx| {
                        resumed.push(id);
                        super::CaptureTurn::advance(cx);
                    });
                }
                assert_eq!(resumed, vec![2]);
            }
            let cancelled = super::CaptureTurn::begin_wait(cx);
            super::CaptureTurn::advance(cx);
            cancelled.resume(cx, |_| panic!("the picker was closed"));
        });
    }

    #[gpui::test]
    fn a_late_pickerless_capture_releases_its_hold_without_claiming_a_copy(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures_util::FutureExt as _;

        cx.update(|cx| {
            cx.set_global(super::PickerlessCaptures(2));
            let late = crate::screenshot::Delivery {
                copy_turn: super::CaptureTurn::current(cx),
                ..Default::default()
            };
            super::CaptureTurn::advance(cx);
            assert!(super::pickerless_capture_finished(cx));
            assert!(late.turn.is_none());
            assert!(!super::pickerless_capture_finished(cx));
            for retry in [false, true] {
                let copied = crate::screenshot_output::copy_after_capture(
                    "late.cap".into(),
                    late.copy_turn,
                    retry,
                    cx,
                );
                assert_eq!(copied.now_or_never(), Some(Ok(())));
            }
        });
    }

    #[gpui::test]
    fn an_old_text_grab_cannot_take_a_new_pickers_history(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let old = super::CaptureTurn::current(cx);
            super::CaptureTurn::advance(cx);
            let next = super::CaptureTurn::current(cx);
            cx.set_global(super::PickerClearedHistory(true));
            assert!(!old.is_current(cx));
            assert!(next.is_current(cx));
            old.restore_after_text_grab(false, cx);
            assert!(super::take_picker_cleared_history(cx));
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_unplug_closes_the_overlay_of_the_output_that_went() {
        use super::wayland_gone_overlays;
        use scap_targets::DisplayId;
        let id = |n: &str| n.parse::<DisplayId>().unwrap();
        let open = [id("0"), id("1")];
        let remembered = vec![(id("0"), "a".to_string()), (id("1"), "b".to_string())];
        // The first output goes. Wayland ids are places in the list, so the
        // display left is now id 0: the overlay made for "a" must close,
        // not the one on the display still there.
        assert_eq!(
            wayland_gone_overlays(&open, &remembered, &["b".to_string()]),
            vec![id("0")]
        );
        assert_eq!(
            wayland_gone_overlays(&open, &remembered, &["a".to_string()]),
            vec![id("1")]
        );
        assert!(
            wayland_gone_overlays(&open, &remembered, &["a".to_string(), "b".to_string()])
                .is_empty()
        );
        // A failed read closes nothing.
        assert!(wayland_gone_overlays(&open, &remembered, &[]).is_empty());
        // An overlay with no known output is left alone.
        assert!(wayland_gone_overlays(&[id("2")], &remembered, &["a".to_string()]).is_empty());
    }

    use super::*;
    use crate::store::{DEFAULT_EXCLUDED_WINDOW_TITLES, WindowExclusion, default_excluded_windows};

    #[tokio::test]
    async fn a_destroyed_gpu_is_evicted_even_before_another_frame_is_submitted() {
        let Ok(shared) = cap_rendering::create_shared_device().await else {
            eprintln!("no wgpu device; skipping");
            return;
        };
        let cached = CachedWgpuDevice::new(shared);
        let reused = cached.try_reuse().expect("healthy GPU should be shared");
        reused.device.destroy();
        assert!(cached.try_reuse().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn every_picker_overlay_leaves_the_screen_before_any_closes() {
        let mut steps = Vec::new();
        close_overlays_in_order(&["external", "laptop"], |overlay, step| {
            steps.push((step, *overlay));
        });
        assert_eq!(
            steps,
            [
                (OverlayClose::Unmap, "external"),
                (OverlayClose::Unmap, "laptop"),
                (OverlayClose::Remove, "external"),
                (OverlayClose::Remove, "laptop"),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_main_window_stays_away_when_the_finished_recording_asks() {
        use crate::store::{GeneralSettings, PostDeletionBehaviour};
        let defaults = GeneralSettings::default();
        let open_link = GeneralSettings {
            show_main_window_after_instant: Some(false),
            ..GeneralSettings::default()
        };
        let show_cap = GeneralSettings {
            disable_auto_open_links: true,
            show_main_window_after_instant: Some(true),
            ..GeneralSettings::default()
        };
        let copy_link = GeneralSettings {
            disable_auto_open_links: true,
            show_main_window_after_instant: Some(false),
            ..GeneralSettings::default()
        };
        let reopen = GeneralSettings {
            post_deletion_behaviour: PostDeletionBehaviour::ReopenRecordingWindow,
            ..GeneralSettings::default()
        };

        assert!(
            !main_stays_away_after(true, false, &defaults, false),
            "the default Instant outcome keeps showing Cap"
        );
        assert!(main_stays_away_after(true, false, &open_link, false));
        assert!(main_stays_away_after(true, false, &copy_link, false));
        assert!(!main_stays_away_after(true, false, &show_cap, false));
        assert!(
            !main_stays_away_after(false, true, &defaults, false),
            "the default deletion outcome keeps showing Cap"
        );
        assert!(main_stays_away_after(false, true, &defaults, true));
        assert!(!main_stays_away_after(false, true, &reopen, true));
        assert!(!main_stays_away_after(false, false, &open_link, true));

        assert!(restored_main_visibility(true, false));
        assert!(!restored_main_visibility(true, true));
        assert!(!restored_main_visibility(false, false));
    }

    #[test]
    fn a_start_waiting_on_the_last_stop_never_runs_over_a_recording() {
        // Released and nothing running: this press starts.
        assert_eq!(after_stop_release(false, false), AfterStopRelease::Start);
        assert_eq!(after_stop_release(true, false), AfterStopRelease::Wait);
        // Another press or a recording got there first: leave quietly, even
        // while the old Stop control is still held, so no error lands on the
        // running recording.
        assert_eq!(after_stop_release(true, true), AfterStopRelease::Leave);
        assert_eq!(after_stop_release(false, true), AfterStopRelease::Leave);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_start_without_any_stop_control_records_with_visible_controls() {
        // No tray watcher and no granted shortcut, before either ever worked.
        assert!(visible_fallback_allowed(
            "Portal request failed: org.freedesktop.portal.Error.NotAllowed: An app id is required",
            false,
        ));
        assert!(visible_fallback_allowed(
            "The recording Stop worker ended",
            false
        ));
        // A control that worked and then vanished keeps the existing stop.
        assert!(!visible_fallback_allowed(
            "The recording Stop tray is no longer available",
            true
        ));
        // A registration that may still be live is not left behind.
        assert!(!visible_fallback_allowed(
            "The recording shortcut registration could not be cleaned up safely: timeout",
            false,
        ));
        assert!(!visible_fallback_allowed(
            "Recording Stop tray registration cleanup is unconfirmed: timeout",
            false,
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn editor_leaves_the_screen_for_the_picker_on_wayland() {
        use EditorVisibilityRoute::{Retained, Unchanged, X11};
        // Wayland hides and shows the editor the way it does the main window.
        assert_eq!(editor_visibility_route(true, true, false), Retained);
        assert_eq!(editor_visibility_route(true, true, true), Retained);
        // X11 maps and unmaps it, as before.
        assert_eq!(editor_visibility_route(false, false, false), X11);
        assert_eq!(editor_visibility_route(false, false, true), X11);
        // A Wayland window that cannot hide itself is left alone.
        assert_eq!(editor_visibility_route(false, true, false), Unchanged);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_replaced_editor_window_excuses_a_visibility_error() {
        assert!(editor_window_replaced(VISIBILITY_WINDOW_CLOSED, true));
        // Closed with nothing in its place is still an error.
        assert!(!editor_window_replaced(VISIBILITY_WINDOW_CLOSED, false));
        // So is every other failure, replaced or not.
        assert!(!editor_window_replaced(
            "Unexpected retained visibility acknowledgement",
            true
        ));
        assert!(!editor_window_replaced("deadline has elapsed", true));
    }

    #[test]
    fn small_display_keeps_editor_and_minimum_size_inside_the_work_area() {
        let available = inset_work_area(Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1024.), px(684.)),
        });
        let preferred = size(px(1275.), px(800.));
        let bounds = fit_window_bounds(
            Bounds::centered_at(available.center(), preferred),
            available,
        );
        assert_eq!(bounds.origin, point(px(16.), px(41.)));
        assert_eq!(bounds.size, size(px(992.), px(652.)));
        assert_eq!(fitted_window_min_size(preferred, bounds), bounds.size);
    }

    #[test]
    fn spacious_display_preserves_preferred_editor_size() {
        let available = inset_work_area(Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1920.), px(995.)),
        });
        let preferred = size(px(1275.), px(800.));
        let centered = Bounds::centered_at(available.center(), preferred);
        assert_eq!(fit_window_bounds(centered, available), centered);
        assert_eq!(fitted_window_min_size(preferred, centered), preferred);
    }

    #[test]
    fn controls_for_an_offscreen_target_stay_on_its_negative_origin_display() {
        let available = inset_work_area(Bounds {
            origin: point(px(-1440.), px(-180.)),
            size: size(px(1440.), px(850.)),
        });
        for origin in [point(px(-2200.), px(-500.)), point(px(20.), px(800.))] {
            let bounds = fit_window_bounds(
                Bounds {
                    origin,
                    size: size(px(CONTROLS_WIDTH), px(CONTROLS_HEIGHT)),
                },
                available,
            );
            assert_eq!(bounds.size, size(px(CONTROLS_WIDTH), px(CONTROLS_HEIGHT)));
            assert!(bounds.origin.x >= available.origin.x);
            assert!(bounds.origin.y >= available.origin.y);
            assert!(bounds.right() <= available.right());
            assert!(bounds.bottom() <= available.bottom());
        }
    }

    #[test]
    fn scaled_work_areas_fit_without_changing_logical_pixel_sizes() {
        for logical_size in [size(px(1280.), px(650.)), size(px(853.), px(455.))] {
            let available = inset_work_area(Bounds {
                origin: point(px(0.), px(0.)),
                size: logical_size,
            });
            let bounds = fit_window_bounds(
                Bounds::centered_at(available.center(), size(px(782.), px(775.))),
                available,
            );
            assert_eq!(bounds.size.width, px(782.));
            assert_eq!(bounds.size.height, logical_size.height - px(32.));
            let minimum = fitted_window_min_size(size(px(780.), px(560.)), bounds);
            assert!(minimum.width <= bounds.size.width);
            assert!(minimum.height <= bounds.size.height);
        }
    }

    #[test]
    fn tiny_work_area_cannot_produce_an_inverted_clamp_range() {
        let available = inset_work_area(Bounds {
            origin: point(px(10.), px(20.)),
            size: size(px(1.), px(1.)),
        });
        let bounds = fit_window_bounds(
            Bounds::centered_at(available.center(), size(px(782.), px(775.))),
            available,
        );
        assert_eq!(bounds, available);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_work_area_preserves_horizontal_and_vertical_display_origins() {
        for display_origin in [
            point(px(-1440.), px(0.)),
            point(px(1920.), px(0.)),
            point(px(0.), px(-900.)),
            point(px(0.), px(1080.)),
            point(px(1691.), px(-1080.)),
        ] {
            let display = Bounds {
                origin: display_origin,
                size: size(px(1440.), px(900.)),
            };
            let available = global_macos_work_area(
                Bounds {
                    origin: point(px(0.), px(25.)),
                    size: size(px(1440.), px(825.)),
                },
                display,
            );
            assert_eq!(available.origin, display_origin + point(px(0.), px(25.)));
            assert_eq!(available.size, size(px(1440.), px(825.)));
        }
    }

    fn area_target(display: &str, x: f64, y: f64, width: f64, height: f64) -> ScreenCaptureTarget {
        ScreenCaptureTarget::Area {
            screen: display.parse().unwrap(),
            bounds: scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(x, y),
                scap_targets::bounds::LogicalSize::new(width, height),
            ),
        }
    }

    #[test]
    fn committed_area_sits_below_start_prompts_until_recording_or_cancel() {
        assert_eq!(recording_outline_level(Phase::Idle, || true), Some(0));
        assert_eq!(recording_outline_level(Phase::Idle, || false), None);
        for phase in [Phase::Starting, Phase::Recording { paused: false }] {
            assert_eq!(
                recording_outline_level(phase, || unreachable!()),
                Some(platform::recording_area_level())
            );
        }
    }

    #[test]
    fn recording_outline_rejects_a_crop_changed_during_start_preflight() {
        let admitted = area_target("1", -120., 80., 640., 480.);
        let same = area_target("1", -120., 80., 640., 480.);
        assert!(area_overlay_matches(&admitted, &same, true));
        for changed in [
            area_target("1", -119., 80., 640., 480.),
            area_target("1", -120., 81., 640., 480.),
            area_target("1", -120., 80., 641., 480.),
            area_target("1", -120., 80., 640., 481.),
            area_target("2", -120., 80., 640., 480.),
        ] {
            assert!(!area_overlay_matches(&admitted, &changed, true));
        }
    }

    #[test]
    fn recording_outline_requires_an_area_and_confirmed_capture_exclusion() {
        let area = area_target("1", 0., 0., 640., 480.);
        assert!(!area_overlay_matches(&area, &area, false));
        for other in [
            ScreenCaptureTarget::Display {
                id: "1".parse().unwrap(),
            },
            ScreenCaptureTarget::Window {
                id: "1".parse().unwrap(),
            },
            ScreenCaptureTarget::CameraOnly,
        ] {
            assert!(!area_overlay_matches(&area, &other, true));
            assert!(!area_overlay_matches(&other, &area, true));
        }
    }

    #[test]
    fn dock_reopen_uses_registered_windows_and_falls_back_after_delete() {
        let editor = WindowHandle::<EditorWindow>::new(1_u64.into());
        let screenshot = WindowHandle::<ScreenshotEditorWindow>::new(2_u64.into());
        let settings = WindowHandle::<SettingsWindow>::new(3_u64.into());
        let candidates = [editor.into(), screenshot.into(), settings.into()];
        let mut live = HashSet::from([editor.window_id(), settings.window_id()]);
        assert_eq!(
            first_registered_reopen_target(candidates, &live),
            Some(editor.into())
        );
        live.remove(&editor.window_id());
        assert_eq!(
            first_registered_reopen_target(candidates, &live),
            Some(settings.into())
        );
        live.clear();
        assert_eq!(first_registered_reopen_target(candidates, &live), None);
    }

    #[test]
    fn old_editor_close_preserves_a_reopened_window_for_the_same_project() {
        let path = PathBuf::from("recording.cap");
        let old = WindowHandle::<EditorWindow>::new(1_u64.into());
        let current = WindowHandle::<EditorWindow>::new(2_u64.into());
        let other = WindowHandle::<EditorWindow>::new(3_u64.into());
        let mut editors = vec![(path.clone(), current), (PathBuf::from("other.cap"), other)];
        assert_eq!(
            take_editor_window(&mut editors, &path, old.window_id()),
            None
        );
        assert_eq!(editors.len(), 2);
        assert_eq!(
            take_editor_window(&mut editors, &path, current.window_id()),
            Some(current)
        );
        assert_eq!(editors, vec![(PathBuf::from("other.cap"), other)]);
    }

    struct DeleteFixture(PathBuf);

    impl DeleteFixture {
        fn new() -> Self {
            let directory = std::env::temp_dir()
                .join(format!("cap-editor-delete-{}", crate::store::new_uuid_v4()));
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("source.mp4"), b"retained recording bytes").unwrap();
            Self(directory)
        }
    }

    impl Drop for DeleteFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn recording_files_are_not_deleted_before_editor_cleanup_finishes() {
        let fixture = DeleteFixture::new();
        let source = fixture.0.join("source.mp4");
        let (complete, completed) = tokio::sync::oneshot::channel();
        let deletion = delete_after_editor_cleanup(
            async { completed.await.map_err(|error| error.to_string()) },
            async { std::fs::remove_file(&source).map_err(|error| error.to_string()) },
        );
        tokio::pin!(deletion);
        tokio::select! {
            biased;
            _ = &mut deletion => panic!("deletion ran before cleanup completed"),
            _ = tokio::task::yield_now() => {}
        }
        assert_eq!(std::fs::read(&source).unwrap(), b"retained recording bytes");
        complete.send(()).unwrap();
        deletion.await.unwrap();
        assert!(!source.exists());
    }

    /// Opens a real project in the editor engine the way an editor window does
    /// (instance, transport driver, a decoded frame), then deletes it the way
    /// the editor's delete button does. Windows refuses to delete a file a
    /// decoder still has open, so the delete must wait for the engine.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn deleting_from_the_editor_releases_the_recordings_media() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("recordings");
        std::fs::create_dir(&library).unwrap();
        let bundle = library.join("delete.cap");
        let spec = cap_verify::catalog::basic(cap_verify::report::Tier::Fast);
        cap_verify::fixture::write_fixture(&spec, &bundle).unwrap();

        let instance = match cap_editor::EditorInstance::new_with_audio_output(
            bundle.clone(),
            |_| {},
            Box::new(|_, _| {}),
            shared_wgpu_device().await,
            Arc::new(cap_editor::AudioOutput::new_headless(Box::new(|_, _| {}))),
        )
        .await
        {
            Ok(instance) => instance,
            Err(error) if error.contains("No GPU adapter found") => {
                eprintln!("skipping: the editor needs a GPU adapter ({error})");
                return;
            }
            Err(error) => panic!("the editor failed to open the project: {error}"),
        };
        let (transport, driver, _engine_stopped) = editor_window::transport();
        tokio::spawn(editor_window::run_transport(instance.clone(), driver));
        let decoded = instance.segment_medias[0]
            .decoders
            .get_frames(0.5, true, true, cap_project::ClipOffsets::default())
            .await;
        assert!(decoded.is_some(), "the editor decoded no frame");

        // The window's transport handle goes away a moment after deletion
        // starts, as it does when the window is torn down, and only then does
        // the driver let go of the engine and its open decoders.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            drop(transport);
        });
        let engine = Arc::downgrade(&instance);
        let result = delete_after_editor_cleanup(
            async {
                release_editor_instance(instance).await;
                Ok(())
            },
            async {
                assert_eq!(
                    engine.strong_count(),
                    0,
                    "deletion started while the editor engine still had the media open"
                );
                crate::library::delete_recording_directory_in(&[library.clone()], &bundle)
            },
        )
        .await;
        assert_eq!(result, Ok(()));
        assert!(!bundle.exists());
    }

    #[cfg(target_os = "linux")]
    fn test_app_windows(editors: Vec<(PathBuf, WindowHandle<EditorWindow>)>) -> AppWindows {
        AppWindows {
            main: WindowHandle::new(u64::MAX.into()),
            controls: None,
            camera: None,
            settings: None,
            onboarding: None,
            mode_select: None,
            teleprompter: None,
            overlays: Vec::new(),
            editors,
            deleting_editors: HashSet::new(),
            preparing_cleanup: crate::editor_preparing::PreparingCleanupRegistry::default(),
            screenshot_editors: Vec::new(),
            main_hidden_for_picker: false,
            main_visible_before_picker: false,
            main_hidden_by_app: false,
            main_closed_by_user: false,
            main_showing_before_settings: false,
            editor_hidden_for_picker: None,
            camera_park: CameraPark::default(),
            camera_preview_hidden: false,
            clean_capture: None,
            clean_capture_generation: 0,
            main_closed_during_count: None,
            visible_capture: None,
            hide_next_capture: false,
            deferred_editors: std::collections::HashMap::new(),
        }
    }

    #[gpui::test]
    fn a_capture_after_a_cancel_waits_until_the_overlays_leave(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;
        use std::time::Duration;

        // On screen for the first two asks, then gone.
        let asks = Rc::new(Cell::new(0u32));
        let done = Rc::new(Cell::new(None));
        let executor = cx.executor();
        cx.foreground_executor()
            .spawn({
                let (asks, done, executor) = (asks.clone(), done.clone(), executor.clone());
                async move {
                    let on_screen = |_: &[u32]| {
                        asks.set(asks.get() + 1);
                        asks.get() <= 2
                    };
                    done.set(Some(wait_until_off_screen(&[7], on_screen, &executor).await));
                }
            })
            .detach();
        cx.run_until_parked();
        assert_eq!(done.get(), None, "still on screen");
        for _ in 0..2 {
            executor.advance_clock(OVERLAYS_LEAVE_POLL);
            cx.run_until_parked();
        }
        assert_eq!(asks.get(), 3);
        assert_eq!(done.get(), None, "gone, one frame to go");
        executor.advance_clock(OVERLAYS_LEAVE_FRAME);
        cx.run_until_parked();
        assert_eq!(done.get(), Some(false));

        // Never leaving: the capture goes ahead after half a second.
        let gave_up = Rc::new(Cell::new(None));
        cx.foreground_executor()
            .spawn({
                let (gave_up, executor) = (gave_up.clone(), executor.clone());
                async move {
                    gave_up.set(Some(wait_until_off_screen(&[7], |_| true, &executor).await));
                }
            })
            .detach();
        for _ in 0..(Duration::from_millis(600).as_millis() / OVERLAYS_LEAVE_POLL.as_millis()) {
            executor.advance_clock(OVERLAYS_LEAVE_POLL);
            cx.run_until_parked();
        }
        assert_eq!(gave_up.get(), Some(true));

        // Nothing dismissed: no wait at all.
        let at_once = Rc::new(Cell::new(None));
        cx.foreground_executor()
            .spawn({
                let (at_once, executor) = (at_once.clone(), executor.clone());
                async move {
                    at_once.set(Some(wait_until_off_screen(&[], |_| true, &executor).await));
                }
            })
            .detach();
        cx.run_until_parked();
        assert_eq!(at_once.get(), Some(false));
    }

    #[gpui::test]
    fn a_picker_or_capture_takes_over_held_captures(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert!(!captures_held_for_next(cx));
            // A picker or a capture takes over: it puts them back itself.
            cx.default_global::<CapturesHeldForNext>().0 = true;
            captures_taken_over(cx);
            assert!(!captures_held_for_next(cx));
        });
    }

    /// Linux hides the bar's camera preview by closing its window. The choice
    /// must survive the close, or the end of the recording never reopens it.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_hidden_linux_camera_preview_is_reopened_after_recording(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut windows = test_app_windows(Vec::new());
            windows.camera = Some(WindowHandle::new((u64::MAX - 1).into()));
            cx.set_global(windows);
            assert!(camera_preview_shown(cx));
            set_camera_preview_shown(false, cx);
            assert!(!camera_preview_shown(cx));
            assert!(cx.global::<AppWindows>().camera.is_none());
            assert!(cx.global::<AppWindows>().camera_preview_hidden);
        });
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_meeting_window_keeps_the_main_window_inputs_on_linux(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(test_app_windows(Vec::new()));
            crate::session::RecordingSession::init(cx);
            crate::feeds::Feeds::init(cx);
            hide_main_for_meeting_window(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(cx.global::<AppWindows>().main_hidden_by_app);
            assert!(
                !crate::feeds::Feeds::global(cx)
                    .read(cx)
                    .mic_input_released()
            );
        });
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn parking_the_main_window_releases_its_inputs_only_when_idle(cx: &mut gpui::TestAppContext) {
        for recording in [false, true] {
            cx.update(|cx| {
                cx.set_global(test_app_windows(Vec::new()));
                let session = crate::session::RecordingSession::init(cx);
                if recording {
                    session.update(cx, |session, _| {
                        session.phase = Phase::Recording { paused: false };
                    });
                }
                crate::feeds::Feeds::init(cx);
                hide_main_and_park_camera_preview(cx);
            });
            cx.run_until_parked();
            cx.update(|cx| {
                assert!(cx.global::<AppWindows>().main_hidden_by_app);
                assert_eq!(
                    crate::feeds::Feeds::global(cx)
                        .read(cx)
                        .mic_input_released(),
                    !recording
                );
            });
        }
    }

    /// A start held for its shortcut already carries the picture, so the
    /// picture cannot change under it.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn the_picture_cannot_change_while_a_clean_capture_holds_a_start(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(test_app_windows(Vec::new()));
            assert!(crate::camera_picture::can_change(cx));
            cx.global_mut::<AppWindows>().clean_capture =
                Some(pending_clean_capture(RecordingMode::Instant, false));
            assert!(!crate::camera_picture::can_change(cx));
        });
    }

    /// A clean capture keeps the bubble closed until its lease is released.
    /// Asking to show the preview while the lease holds must keep it hidden,
    /// so the reopen after the lease is released still brings it back.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_hidden_camera_preview_stays_hidden_while_a_clean_capture_holds_it(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut windows = test_app_windows(Vec::new());
            let mut lease = pending_clean_capture(RecordingMode::Studio, false);
            lease.gate.started = true;
            windows.clean_capture = Some(lease);
            windows.camera_preview_hidden = true;
            cx.set_global(windows);
            set_camera_preview_shown(true, cx);
            assert!(cx.global::<AppWindows>().camera.is_none());
            assert!(cx.global::<AppWindows>().camera_preview_hidden);
        });
    }

    #[cfg(target_os = "linux")]
    struct DeleteOrigin;

    #[cfg(target_os = "linux")]
    impl gpui::Render for DeleteOrigin {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::Empty
        }
    }

    /// A screenshot deleted from a library list (Settings passes the image,
    /// the main window the bundle) closes an editor still open on it, which
    /// would otherwise keep saving edits into a folder that no longer exists.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_library_screenshot_delete_closes_the_editor_open_on_it(cx: &mut gpui::TestAppContext) {
        let library = tempfile::tempdir().unwrap();
        let bundle = library.path().join("Screenshot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        let image = bundle.join("Screenshot.png");
        std::fs::write(&image, b"png").unwrap();
        let key = editor_key(&bundle);
        assert_eq!(screenshot_editor_key(&image).as_ref(), Some(&key));
        assert_eq!(screenshot_editor_key(&bundle).as_ref(), Some(&key));

        for listed in [image.clone(), bundle.clone()] {
            std::fs::create_dir_all(&bundle).unwrap();
            let deleted = screenshot_editor_key(&listed);
            let handle = cx.add_window({
                let key = key.clone();
                move |window, cx| ScreenshotEditorWindow::new(key, window, cx)
            });
            cx.update(|cx| {
                crate::session::RecordingSession::init(cx);
                let mut windows = test_app_windows(Vec::new());
                windows.main_closed_by_user = true;
                windows.screenshot_editors.push((key.clone(), handle));
                cx.set_global(windows);
            });
            std::fs::remove_dir_all(&bundle).unwrap();

            // The window the delete came from closes before the delete
            // finishes; the editor must still close.
            let origin = cx.add_window(|_, _| DeleteOrigin);
            origin
                .update(cx, |_, window, cx| {
                    window
                        .spawn(cx, async move |cx| {
                            finish_library_screenshot_delete(deleted, cx)
                        })
                        .detach();
                    window.remove_window();
                })
                .unwrap();
            cx.run_until_parked();

            assert!(
                handle.update(cx, |_, _, _| ()).is_err(),
                "the editor on {} closed",
                listed.display()
            );
            cx.update(|cx| assert!(cx.global::<AppWindows>().screenshot_editors.is_empty()));
        }
    }

    /// A second library delete while the first is still closing the editor
    /// joins it rather than starting a delete that fails on the first one's
    /// hold on the recording.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_library_delete_while_its_editor_is_closing_joins_that_delete(
        cx: &mut gpui::TestAppContext,
    ) {
        let library = tempfile::tempdir().unwrap();
        let project_path = library.path().join("closing.cap");
        std::fs::create_dir_all(&project_path).unwrap();
        let key = editor_key(&project_path);
        cx.update(|cx| {
            let mut windows = test_app_windows(Vec::new());
            windows.deleting_editors.insert(key.clone());
            cx.set_global(windows);
            assert!(delete_closing_open_editor(&project_path, cx));

            cx.global_mut::<AppWindows>().deleting_editors.remove(&key);
            assert!(!delete_closing_open_editor(&project_path, cx));
        });
        assert!(project_path.is_dir());
    }

    /// Deleting from the library a recording an editor window has open closes
    /// that editor first. An editor that is still opening keeps the window and
    /// the project, and nothing is deleted. Once it can close, the window goes,
    /// it lets go of the project and the whole folder is removed.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_library_delete_closes_the_editor_holding_the_recording(cx: &mut gpui::TestAppContext) {
        let library = tempfile::tempdir().unwrap();
        let dirs = [library.path().to_path_buf()];
        let project_path = library.path().join("open.cap");
        let segment = project_path.join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        let files = [
            project_path.join("recording-meta.json"),
            project_path.join("project-config.json"),
            segment.join("display.mp4"),
            segment.join("cursor.json"),
        ];
        for file in &files {
            std::fs::write(file, b"recording bytes").unwrap();
        }
        let key = editor_key(&project_path);
        let held = crate::library::ProjectOpenInEditor::begin(&key).unwrap();
        let handle = cx.add_window({
            let key = key.clone();
            move |window, cx| {
                let mut editor = EditorWindow::new(key, window, cx);
                editor.hold_project(held);
                editor
            }
        });
        cx.update(|cx| cx.set_global(test_app_windows(vec![(key.clone(), handle)])));

        let opening = cx.update(|cx| close_editor_for_deletion(&key, handle, cx));
        assert_eq!(
            opening.err().as_deref(),
            Some(tr::editor::window::busy::opening())
        );
        cx.update(|cx| {
            let windows = cx.global::<AppWindows>();
            assert_eq!(editor_window_handle(&project_path, cx), Some(handle));
            assert!(windows.deleting_editors.is_empty());
        });
        assert!(
            handle.update(cx, |_, _, _| ()).is_ok(),
            "the editor stays open"
        );
        assert_eq!(
            crate::library::delete_recording_directory_in(&dirs, &project_path),
            Err(tr::dialog::delete_recording::open_in_editor().to_string())
        );
        assert!(files.iter().all(|file| file.is_file()));

        handle
            .update(cx, |editor, window, cx| {
                editor.set_error("unreadable".into(), window, cx)
            })
            .unwrap();
        let closed = cx.update(|cx| close_editor_for_deletion(&key, handle, cx));
        assert!(matches!(closed, Ok(None)));
        assert!(
            handle.update(cx, |_, _, _| ()).is_err(),
            "the editor closed"
        );
        cx.update(|cx| {
            assert_eq!(editor_window_handle(&project_path, cx), None);
            assert!(cx.global::<AppWindows>().deleting_editors.contains(&key));
        });
        assert_eq!(
            crate::library::delete_recording_directory_in(&dirs, &project_path),
            Ok(())
        );
        assert!(!project_path.exists());
    }

    #[tokio::test]
    async fn failed_editor_cleanup_leaves_original_recording_bytes_untouched() {
        let fixture = DeleteFixture::new();
        let source = fixture.0.join("source.mp4");
        let result = delete_after_editor_cleanup(async { Err("cleanup failed".into()) }, async {
            std::fs::remove_file(&source).map_err(|error| error.to_string())
        })
        .await;
        assert_eq!(result, Err("cleanup failed".into()));
        assert_eq!(std::fs::read(source).unwrap(), b"retained recording bytes");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn link_stop_prompts_stay_out_of_the_recording() {
        let recording = Phase::Recording { paused: false };
        let paused = Phase::Recording { paused: true };
        let studio = Some(RecordingMode::Studio);
        let instant = Some(RecordingMode::Instant);
        for target in [
            ScreenCaptureTarget::Display {
                id: "1".parse().unwrap(),
            },
            area_target("1", 0., 0., 100., 100.),
        ] {
            let target = Some(&target);
            assert!(!link_stop_prompt_allowed(target, studio, recording, true));
            assert!(!link_stop_prompt_allowed(target, instant, recording, true));
            assert!(!link_stop_prompt_allowed(target, instant, paused, true));
            assert!(!link_stop_prompt_allowed(target, studio, paused, false));
            assert!(link_stop_prompt_allowed(target, studio, paused, true));
        }
        assert!(!link_stop_prompt_allowed(None, studio, paused, true));
        for target in [
            ScreenCaptureTarget::Window {
                id: "1".parse().unwrap(),
            },
            ScreenCaptureTarget::CameraOnly,
            ScreenCaptureTarget::AudioOnly,
        ] {
            assert!(link_stop_prompt_allowed(
                Some(&target),
                instant,
                recording,
                true
            ));
            assert!(!link_stop_prompt_allowed(
                Some(&target),
                studio,
                Phase::Stopping,
                true
            ));
        }
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn deferred_blank_editor_keeps_its_fresh_blank_mark_and_waits(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = tempfile::tempdir().unwrap();
        let project_path = root.path().join("Untitled.cap");
        let other_path = root.path().join("Other.cap");
        std::fs::create_dir_all(&project_path).unwrap();
        std::fs::create_dir_all(&other_path).unwrap();
        crate::library::mark_fresh_blank(&project_path);
        crate::library::mark_fresh_blank(&other_path);
        cx.update(|cx| {
            cx.set_global(test_app_windows(Vec::new()));
            crate::session::RecordingSession::init(cx);
            let mut lease = pending_clean_capture(RecordingMode::Studio, true);
            lease.gate.started = true;
            cx.global_mut::<AppWindows>().clean_capture = Some(lease);
            assert!(
                open_editor_window(
                    project_path.clone(),
                    None,
                    Some("launcher-token".into()),
                    cx
                )
                .is_none()
            );
            assert!(
                open_editor_window(other_path.clone(), None, Some("other-token".into()), cx)
                    .is_none()
            );
            assert!(open_editor_window(project_path.clone(), None, None, cx).is_none());
            assert!(crate::library::is_fresh_blank(&project_path));
            let deferred = &cx.global::<AppWindows>().deferred_editors;
            assert_eq!(
                deferred
                    .get(&editor_key(&project_path))
                    .and_then(|token| token.as_deref()),
                Some("launcher-token")
            );
            assert_eq!(
                deferred
                    .get(&editor_key(&other_path))
                    .and_then(|token| token.as_deref()),
                Some("other-token")
            );
        });
        assert!(crate::library::take_fresh_blank(&project_path));
        assert!(crate::library::take_fresh_blank(&other_path));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stopping_visible_capture_keeps_windows_waiting() {
        use VisibleCaptureWindowGate::{Open, PauseAndWait, Wait};
        assert_eq!(visible_capture_window_gate(Phase::Idle, false, false), Wait);
        assert_eq!(
            visible_capture_window_gate(Phase::Starting, false, false),
            Wait
        );
        assert_eq!(
            visible_capture_window_gate(Phase::Recording { paused: false }, false, false),
            PauseAndWait
        );
        assert_eq!(
            visible_capture_window_gate(Phase::Recording { paused: true }, false, false),
            Open
        );
        assert_eq!(
            visible_capture_window_gate(Phase::Stopping, false, false),
            Wait
        );
        assert_eq!(
            visible_capture_window_gate(Phase::Stopping, false, true),
            Open
        );
        assert_eq!(visible_capture_window_gate(Phase::Idle, true, false), Wait);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn opening_a_window_never_stops_clean_capture_or_arms_a_later_stop() {
        for phase in [
            Phase::Idle,
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            assert!(!window_can_request_capture_pause(
                Some(RecordingMode::Instant),
                phase
            ));
            assert!(!window_can_request_capture_pause(None, phase));
            assert_eq!(
                window_can_request_capture_pause(Some(RecordingMode::Studio), phase),
                matches!(phase, Phase::Recording { .. })
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn pending_clean_capture(mode: RecordingMode, wayland: bool) -> CleanCaptureUi {
        CleanCaptureUi {
            floating: None,
            generation: 7,
            config: Some(StartConfig {
                mode,
                instant_account: mode.instant_account(),
                instant_resolution_choice: None,
                target: ScreenCaptureTarget::Display {
                    id: "1".parse().unwrap(),
                },
                microphone: None,
                camera: None,
                camera_picture: None,
                device_settings: crate::store::RecordingDeviceSettings::default(),
                input_readiness: crate::feeds::InputReadiness::default(),
                system_audio: false,
                excluded_windows: Vec::new(),
                camera_feed: None,
                mic_feed: None,
                mic_meter: None,
                linux_instant_camera: None,
                linux_instant_picture: None,
                start_gate: None,
            }),
            gate: CleanCaptureGate::default(),
            camera: None,
            camera_was_visible: false,
            main_was_visible: true,
            requested_inputs: CleanCaptureInputs {
                camera: None,
                microphone: None,
            },
            preview_was_rendering: Some(true),
            wayland,
            retained_windows: Vec::new(),
            restoring: false,
            restoration_error: None,
            visible_fallback: None,
            keep_main_away: false,
            countdown: None,
            countdown_shown: false,
            count_after_grant: None,
            counting_after_grant: false,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_restores_the_camera_state_before_both_hides() {
        for (visible, rendering) in [(true, true), (false, true), (true, false), (false, false)] {
            let mut lease = pending_clean_capture(RecordingMode::Studio, false);
            lease.preview_was_rendering = None;
            lease.remember_camera(None, visible, rendering);
            lease.remember_camera(None, false, false);
            assert_eq!(lease.camera_was_visible, visible);
            assert_eq!(lease.preview_was_rendering, Some(rendering));
        }
    }

    /// gpui's test windows report no retained visibility, as a layer-shell
    /// pin or card stack does on KDE and wlroots.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn clean_capture_leaves_a_window_it_cannot_hide_on_screen(cx: &mut gpui::TestAppContext) {
        struct Pin;
        impl gpui::Render for Pin {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::Empty
            }
        }
        let pin = cx.add_window(|_, _| Pin);
        cx.update(|cx| {
            assert_eq!(
                pin.update(cx, |_, window, _| window.retained_visibility()).unwrap(),
                None
            );
            let mut windows = test_app_windows(Vec::new());
            windows.clean_capture = Some(pending_clean_capture(RecordingMode::Studio, true));
            cx.set_global(windows);
            assert!(hide_retained_capture_windows(cx).is_ok());
            let lease = cx.global::<AppWindows>().clean_capture.as_ref().unwrap();
            assert!(lease.retained_windows.is_empty());
        });
    }

    /// The main window must leave the video: when it cannot report its
    /// visibility, the clean capture still refuses.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn clean_capture_refuses_when_the_main_window_cannot_hide(cx: &mut gpui::TestAppContext) {
        struct Main;
        impl gpui::Render for Main {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::Empty
            }
        }
        let main = cx.add_window(|_, _| Main);
        cx.update(|cx| {
            let mut windows = test_app_windows(Vec::new());
            windows.main = WindowHandle::new(main.window_id());
            windows.clean_capture = Some(pending_clean_capture(RecordingMode::Studio, true));
            cx.set_global(windows);
            assert!(hide_retained_capture_windows(cx).is_err());
            let lease = cx.global::<AppWindows>().clean_capture.as_ref().unwrap();
            assert!(lease.retained_windows.is_empty());
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_delayed_start_consumes_only_the_started_generation() {
        use global_hotkey::HotKeyState::{Pressed, Released};
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            for wayland in [false, true] {
                let mut lease = pending_clean_capture(mode, wayland);
                let generation = lease.generation;
                assert!(lease.take_start_config(generation).is_none());
                assert_eq!(lease.gate.shortcut(Pressed), None);
                assert!(lease.take_start_config(generation).is_none());
                assert_eq!(
                    lease.gate.shortcut(Released),
                    Some(CleanCaptureAction::Start)
                );
                assert!(lease.take_start_config(generation + 1).is_none());
                assert!(lease.config.is_some());
                assert!(lease.take_start_config(generation).is_some());
                assert!(lease.take_start_config(generation).is_none());
                assert_eq!(lease.gate.shortcut(Pressed), None);
                assert_eq!(
                    lease.gate.shortcut(Released),
                    Some(CleanCaptureAction::Stop)
                );
                assert!(lease.gate.started);
                if wayland {
                    assert!(lease.begin_restore());
                    assert!(lease.config.is_none());
                    assert!(lease.gate.started);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_stop_cancels_delayed_start_before_restore_finishes() {
        use global_hotkey::HotKeyState::{Pressed, Released};
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            let mut lease = pending_clean_capture(mode, true);
            let generation = lease.generation;
            assert_eq!(lease.gate.shortcut(Pressed), None);
            assert_eq!(
                lease.gate.shortcut(Released),
                Some(CleanCaptureAction::Start)
            );
            assert_eq!(lease.gate.shortcut(Pressed), None);
            assert_eq!(
                lease.gate.shortcut(Released),
                Some(CleanCaptureAction::Stop)
            );
            assert!(lease.begin_restore());
            assert!(lease.config.is_none());
            assert!(lease.restoring);
            assert!(lease.gate.started);
            assert!(lease.take_start_config(generation).is_none());
            assert!(!lease.begin_restore());
            assert!(lease.take_start_config(generation).is_none());
            lease.restoration_error = Some("Stop cleanup is unconfirmed".into());
            assert!(lease.take_start_config(generation).is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_delayed_start_rejects_restoring_and_failed_leases() {
        for (restoring, restoration_error) in [
            (true, None),
            (false, Some("Window restoration failed")),
            (true, Some("Stop cleanup failed")),
        ] {
            let mut lease = pending_clean_capture(RecordingMode::Studio, true);
            lease.gate.started = true;
            lease.restoring = restoring;
            lease.restoration_error = restoration_error.map(str::to_string);
            assert!(lease.take_start_config(lease.generation).is_none());
            assert!(lease.config.is_some());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_restoration_invalidates_preflight_config() {
        for started in [false, true] {
            let mut lease = pending_clean_capture(RecordingMode::Studio, true);
            lease.gate.started = started;
            assert!(lease.begin_restore());
            assert!(lease.config.is_none());
            assert_eq!(lease.gate.started, started);
            assert!(lease.take_start_config(lease.generation).is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_restore_retry_requires_safe_idle_wayland_failure() {
        for phase in [
            Phase::Idle,
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            for cleanup_safe in [false, true] {
                for (wayland, failed) in
                    [(false, false), (false, true), (true, false), (true, true)]
                {
                    let mut lease = pending_clean_capture(RecordingMode::Studio, wayland);
                    lease.gate.started = true;
                    lease.restoring = true;
                    lease.restoration_error = failed.then(|| "Window restoration failed".into());
                    let permitted = phase == Phase::Idle && cleanup_safe && wayland && failed;
                    assert_eq!(lease.prepare_restore_retry(phase, cleanup_safe), permitted);
                    if permitted {
                        assert!(lease.config.is_none());
                        assert!(lease.restoration_error.is_none());
                        assert!(!lease.restoring);
                        assert!(lease.take_start_config(7).is_none());
                        assert!(lease.begin_restore());
                    } else {
                        assert!(lease.config.is_some());
                        assert_eq!(lease.restoration_error.is_some(), failed);
                        assert!(lease.restoring);
                    }
                    assert_eq!(lease.generation, 7);
                    assert!(lease.gate.started);
                    assert!(lease.take_start_config(7).is_none());
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_restore_retry_allows_one_attempt_per_failure() {
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            for started in [false, true] {
                let mut lease = pending_clean_capture(mode, true);
                lease.gate.started = started;
                assert!(lease.begin_restore());
                for error in ["Window restoration failed", "Stop cleanup failed"] {
                    lease.restoration_error = Some(error.into());
                    lease.keep_main_away = true;
                    assert!(!lease.begin_restore());
                    assert!(lease.prepare_restore_retry(Phase::Idle, true));
                    assert!(
                        !lease.keep_main_away,
                        "a retry asked for by reopening Cap brings the main window back"
                    );
                    assert!(lease.begin_restore());
                    assert!(!lease.prepare_restore_retry(Phase::Idle, true));
                    assert!(!lease.begin_restore());
                    assert!(lease.config.is_none());
                    assert!(lease.restoration_error.is_none());
                    assert!(lease.restoring);
                    assert_eq!(lease.generation, 7);
                    assert_eq!(lease.gate.started, started);
                    assert_eq!(lease.preview_was_rendering, Some(true));
                    assert!(lease.main_was_visible);
                    assert!(lease.take_start_config(7).is_none());
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_reopen_waits_for_owned_wayland_restoration() {
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            for started in [false, true] {
                let mut lease = pending_clean_capture(mode, true);
                lease.gate.started = started;
                assert!(lease.begin_restore());
                for _ in 0..2 {
                    assert_eq!(
                        clean_capture_reopen_action(Some(&mut lease), Phase::Idle, true),
                        CleanCaptureReopenAction::WaitForRestore
                    );
                    assert!(lease.restoring);
                    assert!(lease.restoration_error.is_none());
                    assert!(lease.config.is_none());
                    assert_eq!(lease.gate.started, started);
                    assert_eq!(lease.generation, 7);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_reopen_retries_failure_then_waits_until_cleanup() {
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            for started in [false, true] {
                let mut lease = pending_clean_capture(mode, true);
                lease.gate.started = started;
                assert!(lease.begin_restore());
                for error in ["Window restoration failed", "Stop cleanup failed"] {
                    lease.restoration_error = Some(error.into());
                    assert_eq!(
                        clean_capture_reopen_action(Some(&mut lease), Phase::Idle, true),
                        CleanCaptureReopenAction::RetryRestore
                    );
                    assert!(lease.take_start_config(7).is_none());
                    assert!(lease.begin_restore());
                    assert_eq!(
                        clean_capture_reopen_action(Some(&mut lease), Phase::Idle, true),
                        CleanCaptureReopenAction::WaitForRestore
                    );
                    assert!(lease.restoring);
                    assert!(lease.restoration_error.is_none());
                    assert_eq!(lease.gate.started, started);
                    assert_eq!(lease.generation, 7);
                }
                assert_eq!(
                    clean_capture_reopen_action(None, Phase::Idle, true),
                    CleanCaptureReopenAction::Continue
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_reopen_preserves_other_paths_and_rejects_unsafe_retry() {
        use CleanCaptureReopenAction::{Continue, WaitForRestore};
        for (phase, cleanup_safe, wayland, restoring, failed, expected) in [
            (Phase::Idle, true, false, false, false, Continue),
            (Phase::Idle, true, false, true, true, Continue),
            (Phase::Idle, true, true, false, false, Continue),
            (Phase::Idle, false, true, true, true, WaitForRestore),
            (Phase::Starting, true, true, true, true, WaitForRestore),
            (
                Phase::Recording { paused: false },
                true,
                true,
                true,
                true,
                WaitForRestore,
            ),
            (
                Phase::Recording { paused: true },
                true,
                true,
                true,
                true,
                WaitForRestore,
            ),
            (Phase::Stopping, true, true, true, true, WaitForRestore),
        ] {
            let mut lease = pending_clean_capture(RecordingMode::Studio, wayland);
            lease.restoring = restoring;
            lease.restoration_error = failed.then(|| "Window restoration failed".into());
            assert_eq!(
                clean_capture_reopen_action(Some(&mut lease), phase, cleanup_safe),
                expected
            );
            assert!(lease.config.is_some());
            assert_eq!(lease.restoring, restoring);
            assert_eq!(lease.restoration_error.is_some(), failed);
            assert_eq!(lease.generation, 7);
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn restoration_waits_for_the_last_owned_window() {
        let (send, receive) = flume::bounded::<anyhow::Result<(u64, bool)>>(1);
        let receipt = async move { receive.recv_async().await };
        let mut restored = Box::pin(acknowledge_restored_windows(
            vec![(true, receipt)],
            Vec::new(),
        ));
        assert!(futures_util::poll!(&mut restored).is_pending());
        send.send(Ok((1, true))).unwrap();
        restored.await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn restoration_keeps_errors_and_checks_every_window() {
        let receipts = vec![
            (true, std::future::ready(Ok::<_, String>(Ok((1, false))))),
            (
                true,
                std::future::ready(Err::<anyhow::Result<(u64, bool)>, _>(
                    "window closed".to_string(),
                )),
            ),
        ];
        let error = acknowledge_restored_windows(receipts, vec!["missing window".into()])
            .await
            .unwrap_err();
        assert!(error.contains("wrong visibility"));
        assert!(error.contains("window closed"));
        assert!(error.contains("missing window"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn restoration_ignores_superseded_visibility_requests() {
        let receipts = vec![
            (
                true,
                std::future::ready(Ok::<_, String>(Err(anyhow::anyhow!(VISIBILITY_SUPERSEDED)))),
            ),
            (false, std::future::ready(Ok::<_, String>(Ok((2, false))))),
        ];
        acknowledge_restored_windows(receipts, Vec::new())
            .await
            .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_visible_controls_wait_for_the_wayland_share_before_counting() {
        use crate::linux_controls_place::Desktop;
        for desktop in [Desktop::LayerShell, Desktop::Placed] {
            assert_eq!(visible_count_after_grant(desktop, 3), Some(3));
            assert_eq!(visible_count_after_grant(desktop, 0), None);
        }
        assert_eq!(visible_count_after_grant(Desktop::X11, 3), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_countdown_holds_the_start_until_zero() {
        use global_hotkey::HotKeyState::{Pressed, Released};
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            for wayland in [false, true] {
                let mut lease = pending_clean_capture(mode, wayland);
                let generation = lease.generation;
                assert_eq!(lease.gate.shortcut(Pressed), None);
                assert_eq!(
                    lease.gate.shortcut(Released),
                    Some(CleanCaptureAction::Start)
                );
                lease.countdown = Some(3);
                assert!(lease.take_start_config(generation).is_none());
                assert_eq!(lease.countdown_tick(generation + 1), None);
                assert_eq!(lease.countdown_tick(generation), Some(2));
                assert_eq!(lease.countdown_tick(generation), Some(1));
                assert!(lease.take_start_config(generation).is_none());
                assert!(!lease.countdown_shown);
                assert_eq!(lease.countdown_tick(generation), Some(0));
                assert!(lease.countdown_shown);
                assert_eq!(lease.countdown, None);
                assert_eq!(lease.countdown_tick(generation), None);
                assert!(lease.take_start_config(generation).is_some());
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_close_during_the_count_keeps_main_hidden_once_and_only_when_recent() {
        let now = std::time::Instant::now();
        let mut fresh = Some(now);
        assert!(take_recent_close(&mut fresh, now));
        assert_eq!(fresh, None);
        assert!(!take_recent_close(&mut fresh, now));

        let mut stale = now.checked_sub(MAIN_CLOSE_KEEPS_FOR + std::time::Duration::from_secs(1));
        assert!(stale.is_some());
        assert!(!take_recent_close(&mut stale, now));
        assert_eq!(stale, None);

        let mut none = None;
        assert!(!take_recent_close(&mut none, now));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_studio_fits_scaled_outputs_without_a_pointer_target() {
        let display = |width, height| Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(width), px(height)),
        };
        let preferred = size(px(1275.), px(800.));
        let small = display(1067., 600.);
        let large = display(1920., 1080.);
        for outputs in [[small, large], [large, small]] {
            let fit = wayland_editor_fallback(outputs.into_iter()).unwrap();
            let area = inset_work_area(wayland_editor_area(fit));
            let bounds = fit_window_bounds(Bounds::centered_at(area.center(), preferred), area);
            assert_eq!(bounds.size, size(px(1035.), px(488.)));
            assert_eq!(fitted_window_min_size(preferred, bounds), bounds.size);
            assert!(bounds.size.height + px(40. + 28.) <= small.size.height);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_editor_keeps_the_toolbar_on_screen_for_a_full_display_screenshot() {
        for (width, height) in [(1600., 900.), (1280., 720.), (960., 540.)] {
            let display = Bounds {
                origin: point(px(-width), px(0.)),
                size: size(px(width), px(height)),
            };
            let area = inset_work_area(wayland_editor_area(display));
            let bounds = fit_window_bounds(
                Bounds::centered_at(display.center(), size(px(width + 100.), px(height + 203.))),
                area,
            );
            assert!(bounds.size.width < px(width));
            assert!(bounds.size.height + px(40. + 28.) < px(height));
            assert!(bounds.origin.x >= display.origin.x);
            assert!(bounds.origin.x + bounds.size.width <= px(0.));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_cancel_reopens_the_recorder_after_setup_unless_the_window_was_closed() {
        for wayland in [false, true] {
            let mut lease = pending_clean_capture(RecordingMode::Studio, wayland);
            lease.main_was_visible = false;
            assert_eq!(lease.cancel_main_visibility(true), Some(true));
            assert_eq!(lease.cancel_main_visibility(false), Some(false));
            lease.gate.started = true;
            assert_eq!(lease.cancel_main_visibility(true), None);
            lease.countdown = Some(3);
            assert_eq!(lease.cancel_main_visibility(true), Some(true));
            assert_eq!(lease.cancel_main_visibility(false), Some(false));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_countdown_ends_when_cancelled_or_stopped() {
        use global_hotkey::HotKeyState::{Pressed, Released};
        for wayland in [false, true] {
            let mut lease = pending_clean_capture(RecordingMode::Studio, wayland);
            let generation = lease.generation;
            assert_eq!(lease.gate.shortcut(Pressed), None);
            assert_eq!(
                lease.gate.shortcut(Released),
                Some(CleanCaptureAction::Start)
            );
            lease.countdown = Some(3);
            assert_eq!(lease.countdown_tick(generation), Some(2));
            assert_eq!(lease.gate.shortcut(Pressed), None);
            assert_eq!(
                lease.gate.shortcut(Released),
                Some(CleanCaptureAction::Stop)
            );
            assert!(lease.counting());
            lease.restore_main_as(true, |_| true);
            assert!(lease.main_was_visible);
            lease.restore_main_as(false, |_| true);
            assert!(!lease.main_was_visible);
            lease.countdown = None;
            assert!(!lease.counting());
            lease.counting_after_grant = true;
            assert!(lease.counting());
            lease.counting_after_grant = false;
            assert!(lease.begin_restore());
            assert_eq!(lease.countdown_tick(generation), None);
            assert!(!lease.countdown_shown);
            assert!(lease.take_start_config(generation).is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_requires_delivered_press_and_release() {
        use global_hotkey::HotKeyState::{Pressed, Released};
        let mut gate = CleanCaptureGate::default();
        assert_eq!(gate.shortcut(Released), None);
        assert_eq!(gate.shortcut(Pressed), None);
        assert!(!gate.started);
        assert_eq!(gate.shortcut(Pressed), None);
        assert_eq!(gate.shortcut(Released), Some(CleanCaptureAction::Start));
        assert!(gate.started);
        assert_eq!(gate.shortcut(Released), None);
        assert_eq!(gate.shortcut(Pressed), None);
        assert_eq!(gate.shortcut(Released), Some(CleanCaptureAction::Stop));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_restart_keeps_stop_and_new_lease_requires_proof() {
        use global_hotkey::HotKeyState::{Pressed, Released};
        let mut gate = CleanCaptureGate {
            pressed: false,
            started: true,
        };
        assert_eq!(gate.shortcut(Pressed), None);
        assert_eq!(gate.shortcut(Released), Some(CleanCaptureAction::Stop));
        let mut new_gate = CleanCaptureGate::default();
        assert_eq!(new_gate.shortcut(Released), None);
        assert!(!new_gate.started);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn monitor_capture_uses_acknowledged_visibility_on_x11_and_wayland() {
        let display = ScreenCaptureTarget::Display {
            id: "1".parse().unwrap(),
        };
        let area = ScreenCaptureTarget::Area {
            screen: "1".parse().unwrap(),
            bounds: scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(0.0, 0.0),
                scap_targets::bounds::LogicalSize::new(100.0, 100.0),
            ),
        };
        let window = ScreenCaptureTarget::Window {
            id: "1".parse().unwrap(),
        };
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            for camera_requested in [false, true] {
                for target in [&display, &area] {
                    assert!(clean_capture_supported(
                        mode,
                        target,
                        camera_requested,
                        true
                    ));
                    assert!(clean_capture_supported(
                        mode,
                        target,
                        camera_requested,
                        false
                    ));
                }
            }
        }
        for target in [&window, &ScreenCaptureTarget::CameraOnly] {
            assert!(!clean_capture_supported(
                RecordingMode::Studio,
                target,
                true,
                true
            ));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_capture_covers_screen_overlays_but_not_camera_only() {
        let display = ScreenCaptureTarget::Display {
            id: "1".parse().unwrap(),
        };
        assert!(clean_capture_supported(
            RecordingMode::Studio,
            &display,
            false,
            false
        ));
        assert!(clean_capture_supported(
            RecordingMode::Studio,
            &display,
            false,
            true
        ));
        assert!(clean_capture_supported(
            RecordingMode::Instant,
            &display,
            false,
            false
        ));
        assert!(!clean_capture_supported(
            RecordingMode::Studio,
            &ScreenCaptureTarget::CameraOnly,
            true,
            false
        ));
        assert!(!clean_capture_supported(
            RecordingMode::Studio,
            &ScreenCaptureTarget::Window {
                id: "1".parse().unwrap()
            },
            true,
            false
        ));
        let window = ScreenCaptureTarget::Window {
            id: "1".parse().unwrap(),
        };
        assert!(clean_capture_supported(
            RecordingMode::Instant,
            &window,
            true,
            false
        ));
        assert!(!clean_capture_supported(
            RecordingMode::Instant,
            &window,
            false,
            false
        ));
        assert!(!clean_capture_supported(
            RecordingMode::Instant,
            &window,
            true,
            true
        ));
        assert!(!clean_capture_supported(
            RecordingMode::Instant,
            &ScreenCaptureTarget::CameraOnly,
            true,
            false
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_camera_maps_physical_origins_without_monitor_scale_guessing() {
        use camera_window::{LinuxCameraPhysicalRect, LinuxCameraRecordingSnapshot};
        let capture = LinuxCameraPhysicalRect {
            x: -1920,
            y: -1200,
            width: 1920,
            height: 1080,
        };
        let snapshot = LinuxCameraRecordingSnapshot {
            content_rect: LinuxCameraPhysicalRect {
                x: -1860,
                y: -1100,
                width: 230,
                height: 230,
            },
            state: crate::store::CameraWindowState::default(),
            corner_radius_pixels: 115.0,
        };
        let presentation = linux_camera_presentation(snapshot, capture).unwrap();
        assert_eq!(presentation.rect.x, 60);
        assert_eq!(presentation.rect.y, 100);
        assert_eq!(presentation.rect.width, 230);
        assert_eq!(presentation.rect.height, 230);
        assert_eq!(
            presentation.shape,
            cap_recording::instant_recording::LinuxCameraShape::Round
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_camera_keeps_live_full_shape_mirror_and_effect_request() {
        use crate::store::{BlurMode, CameraShape, CameraWindowState};
        use camera_window::{LinuxCameraPhysicalRect, LinuxCameraRecordingSnapshot};
        use cap_recording::instant_recording::{LinuxCameraEffect, LinuxCameraShape};
        let capture = LinuxCameraPhysicalRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let snapshot = LinuxCameraRecordingSnapshot {
            content_rect: LinuxCameraPhysicalRect {
                x: 160,
                y: 80,
                width: 600,
                height: 300,
            },
            state: CameraWindowState {
                shape: CameraShape::Full,
                mirrored: true,
                background_blur: BlurMode::Heavy,
                ..CameraWindowState::default()
            },
            corner_radius_pixels: 36.0,
        };
        let presentation = linux_camera_presentation(snapshot, capture).unwrap();
        assert!(presentation.mirrored);
        assert_eq!(presentation.effect, LinuxCameraEffect::BackgroundBlur);
        assert_eq!(presentation.rect.width, 600);
        assert_eq!(presentation.rect.height, 300);
        assert_eq!(
            presentation.shape,
            LinuxCameraShape::RoundedRectangle { radius_pixels: 36 }
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_camera_does_not_crop_or_omit_an_outside_preview() {
        use camera_window::{LinuxCameraPhysicalRect, LinuxCameraRecordingSnapshot};
        let capture = LinuxCameraPhysicalRect {
            x: 100,
            y: 100,
            width: 1000,
            height: 600,
        };
        for (x, y) in [(99, 100), (100, 99), (871, 100), (100, 471)] {
            let snapshot = LinuxCameraRecordingSnapshot {
                content_rect: LinuxCameraPhysicalRect {
                    x,
                    y,
                    width: 230,
                    height: 230,
                },
                state: crate::store::CameraWindowState::default(),
                corner_radius_pixels: 115.0,
            };
            let error = linux_camera_presentation(snapshot, capture).unwrap_err();
            assert!(error.to_string().contains("Move the whole camera preview"));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_camera_preserves_one_pixel_rounding_without_square_crop() {
        use camera_window::{LinuxCameraPhysicalRect, LinuxCameraRecordingSnapshot};
        let capture = LinuxCameraPhysicalRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let mut snapshot = LinuxCameraRecordingSnapshot {
            content_rect: LinuxCameraPhysicalRect {
                x: 200,
                y: 100,
                width: 307,
                height: 306,
            },
            state: crate::store::CameraWindowState::default(),
            corner_radius_pixels: 153.3333,
        };
        let presentation = linux_camera_presentation(snapshot, capture).unwrap();
        assert_eq!(presentation.rect.width, 307);
        assert_eq!(presentation.rect.height, 306);
        assert_eq!(
            presentation.shape,
            cap_recording::instant_recording::LinuxCameraShape::RoundedRectangle {
                radius_pixels: 153
            }
        );
        snapshot.content_rect.width = 308;
        assert!(linux_camera_presentation(snapshot, capture).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_camera_reference_keeps_odd_window_dimensions_and_rejects_invalid_bounds() {
        let bounds = linux_window_capture_bounds(-40.0, 31.0, 1281.0, 721.0).unwrap();
        assert_eq!((bounds.x, bounds.y), (-40, 31));
        assert_eq!((bounds.width, bounds.height), (1281, 721));
        for value in [
            f64::NAN,
            f64::INFINITY,
            0.0,
            1.0,
            400.5,
            f64::from(u32::MAX),
        ] {
            assert!(linux_window_capture_bounds(0.0, 0.0, value, 720.0).is_err());
        }
        assert!(linux_window_capture_bounds(-0.5, 0.0, 1280.0, 720.0).is_err());
        assert!(linux_window_capture_bounds(0.0, f64::INFINITY, 1280.0, 720.0).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_camera_area_reference_uses_shared_capture_edge_rounding() {
        let capture = cap_recording::sources::screen_capture::x11_capture_rect(
            -1920.0,
            0.0,
            1920.0,
            1080.0,
            Some((10.25, 20.5, 800.25, 600.25)),
        )
        .unwrap();
        assert_eq!(capture, (-1910, 20, 800, 600));
    }

    /// Notes put Cap's window away; closing them brings it back unless the
    /// setting is off, the user closed or reopened Cap's window themselves,
    /// Settings is open, or a recording keeps it hidden.
    #[test]
    fn closing_the_notes_brings_cap_back_only_when_notes_put_it_away() {
        assert!(show_cap_after_notes(true, true, false, false, true));
        assert!(!show_cap_after_notes(false, true, false, false, true));
        assert!(!show_cap_after_notes(true, false, false, false, true));
        assert!(!show_cap_after_notes(true, true, true, false, true));
        assert!(!show_cap_after_notes(true, true, false, true, true));
        assert!(!show_cap_after_notes(true, true, false, false, false));
    }

    /// Settings opened from a video editor closes back onto it: the main
    /// window was hidden by the editor, so it stays away. Opened from the
    /// main window, with no video editor open, or with a screenshot editor
    /// open, it comes back as before.
    #[test]
    fn settings_closing_leaves_a_video_editor_in_front() {
        let over_an_editor = !cfg!(target_os = "macos");
        assert_eq!(
            reveal_main_after_settings_close(false, true, false, false, 1, 0),
            over_an_editor
        );
        assert_eq!(
            reveal_main_after_settings_close(false, true, false, false, 3, 0),
            over_an_editor
        );
        assert!(reveal_main_after_settings_close(
            false, true, false, true, 1, 0
        ));
        assert!(reveal_main_after_settings_close(
            false, true, false, true, 0, 0
        ));
        assert!(reveal_main_after_settings_close(
            false, true, false, false, 0, 0
        ));
        assert!(reveal_main_after_settings_close(
            false, true, false, false, 0, 1
        ));
        assert!(reveal_main_after_settings_close(
            false, true, false, false, 1, 1
        ));
        for video_editors in [0, 1] {
            for screenshot_editors in [0, 1] {
                for showing in [false, true] {
                    assert!(!reveal_main_after_settings_close(
                        true,
                        true,
                        false,
                        showing,
                        video_editors,
                        screenshot_editors
                    ));
                    assert!(!reveal_main_after_settings_close(
                        false,
                        false,
                        false,
                        showing,
                        video_editors,
                        screenshot_editors
                    ));
                    assert!(!reveal_main_after_settings_close(
                        false,
                        true,
                        true,
                        showing,
                        video_editors,
                        screenshot_editors
                    ));
                }
            }
        }
    }

    /// Off macOS an open editor changes nothing about what closing Settings
    /// does.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn settings_closing_is_unchanged_off_macos() {
        for bits in 0..64u8 {
            let [notes_open, idle, closed_by_user, showing, video, screenshot] =
                [0, 1, 2, 3, 4, 5].map(|bit| bits & (1 << bit) != 0);
            assert_eq!(
                reveal_main_after_settings_close(
                    notes_open,
                    idle,
                    closed_by_user,
                    showing,
                    usize::from(video),
                    usize::from(screenshot)
                ),
                !notes_open && idle && !closed_by_user,
                "{bits:06b}"
            );
        }
    }

    #[test]
    fn settings_notes_whether_the_main_window_was_showing() {
        assert!(main_showing_as_settings_opens(
            false, false, false, false, false
        ));
        assert!(!main_showing_as_settings_opens(
            true, false, true, false, false
        ));
        assert!(!main_showing_as_settings_opens(
            true, false, false, true, false
        ));
        // Brought back from the Dock: the app still has it down as hidden.
        assert!(main_showing_as_settings_opens(
            false, false, true, false, true
        ));
        // Settings already open: it hid the main window itself.
        assert!(main_showing_as_settings_opens(
            true, true, true, false, false
        ));
        assert!(!main_showing_as_settings_opens(
            false, true, true, false, false
        ));
        // Brought back over Settings since, then Settings asked for again.
        assert!(main_showing_as_settings_opens(
            false, true, false, false, false
        ));
        assert!(main_showing_as_settings_opens(
            false, true, true, false, true
        ));
        // On screen wins over a close the app still remembers.
        assert!(main_showing_as_settings_opens(
            false, false, false, true, true
        ));
    }

    /// `restore_main_windows_if_no_editors` (`lib.rs:6242-6262`): the main
    /// window comes back only when the closing editor was the last one of
    /// either kind *and* no Settings window exists. Settings -> Recordings ->
    /// open studio editor -> close must land back on Settings, not main.
    #[test]
    fn main_window_never_returns_over_an_open_settings_window() {
        // The reported flow: last editor closes while Settings is open.
        assert!(!reveal_main_after_editor_close(0, true, true, false, false));
        // Focus goes back to the user's app once the last editor closes.
        assert_eq!(focus_after_editor_close(0, false, Some(42)), Some(42));
        assert_eq!(focus_after_editor_close(1, false, Some(42)), None);
        assert_eq!(focus_after_editor_close(0, true, Some(42)), None);
        assert_eq!(focus_after_editor_close(0, false, None), None);
        // No Settings: the last editor closing reveals main.
        assert!(reveal_main_after_editor_close(0, false, true, false, false));
        // Other editors still open keep main hidden either way.
        assert!(!reveal_main_after_editor_close(
            1, false, true, false, false
        ));
        assert!(!reveal_main_after_editor_close(1, true, true, false, false));
        // Mid-recording the session observer owns the reveal, not this path.
        assert!(!reveal_main_after_editor_close(
            0, false, false, false, false
        ));
    }

    /// A shortcut recording with the main window closed opens the editor
    /// afterwards; closing that editor must not bring the main window back.
    #[test]
    fn main_window_closed_by_the_user_stays_closed_after_the_last_editor() {
        assert!(!reveal_main_after_editor_close(0, false, true, true, false));
    }

    #[test]
    fn closing_the_last_editor_keeps_main_hidden_only_when_asked() {
        assert!(reveal_main_after_editor_close(0, false, true, false, false));
        assert!(!reveal_main_after_editor_close(0, false, true, false, true));
        assert!(!reveal_main_after_editor_close(1, false, true, false, true));
        assert!(!reveal_main_after_editor_close(0, true, true, false, true));
        assert!(!reveal_main_after_editor_close(
            0, false, false, false, true
        ));
        assert!(!reveal_main_after_editor_close(0, false, true, true, true));
    }

    #[test]
    fn inputs_are_released_only_when_the_setting_is_what_hides_main() {
        assert!(main_kept_hidden_after_editor_close(
            0, false, true, false, true, true
        ));
        assert!(!main_kept_hidden_after_editor_close(
            0, false, true, false, false, true
        ));
        assert!(!main_kept_hidden_after_editor_close(
            1, false, true, false, true, true
        ));
        assert!(!main_kept_hidden_after_editor_close(
            0, true, true, false, true, true
        ));
        assert!(!main_kept_hidden_after_editor_close(
            0, false, false, false, true, true
        ));
        assert!(!main_kept_hidden_after_editor_close(
            0, false, true, true, true, true
        ));
    }

    #[test]
    fn a_recorder_reopened_with_the_editor_open_keeps_its_inputs() {
        assert!(!main_kept_hidden_after_editor_close(
            0, false, true, false, true, false
        ));
    }

    #[test]
    fn cancelling_a_picker_keeps_main_hidden_only_when_asked() {
        assert!(reveal_main_after_picker_cancel(true, false, true, false, false));
        assert!(reveal_main_after_picker_cancel(true, true, true, false, false));
        assert!(!reveal_main_after_picker_cancel(true, false, true, true, false));
        assert!(reveal_main_after_picker_cancel(true, true, true, true, false));
        assert!(!reveal_main_after_picker_cancel(false, true, true, false, false));
        assert!(!reveal_main_after_picker_cancel(true, true, false, false, false));
    }

    #[test]
    fn cancelling_a_screenshot_picker_leaves_main_as_it_was() {
        // Closed before the picker: stays closed, with or without the setting.
        assert!(!reveal_main_after_picker_cancel(true, false, true, false, true));
        assert!(!reveal_main_after_picker_cancel(true, false, true, true, true));
        // Open before: comes back.
        assert!(reveal_main_after_picker_cancel(true, true, true, false, true));
        assert!(reveal_main_after_picker_cancel(true, true, true, true, true));
    }

    #[test]
    fn reopening_a_picker_keeps_the_visibility_from_before_the_first() {
        assert!(picker_start_visibility(false, false, true));
        assert!(!picker_start_visibility(false, true, false));
        assert!(picker_start_visibility(true, true, false));
        assert!(!picker_start_visibility(true, false, true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_picker_on_linux_reads_whether_the_main_window_was_open() {
        // Wayland's kept visibility answers first, with no X11 call.
        assert!(!picker_main_visibility(Some(false), || unreachable!()));
        assert!(picker_main_visibility(Some(true), || unreachable!()));
        // X11's map state next.
        assert!(!picker_main_visibility(None, || Some(false)));
        assert!(picker_main_visibility(None, || Some(true)));
        // Neither answers: on screen, so a cancel still brings it back.
        assert!(picker_main_visibility(None, || None));

        // A main window closed before the picker stays closed after a
        // screenshot cancel, and after a recording cancel under "Stay
        // hidden", as on macOS. "Show Cap" still brings it back.
        let closed = picker_main_visibility(Some(false), || None);
        assert!(!reveal_main_after_picker_cancel(true, closed, true, false, true));
        assert!(!reveal_main_after_picker_cancel(true, closed, true, true, false));
        assert!(reveal_main_after_picker_cancel(true, closed, true, false, false));
        let open = picker_main_visibility(Some(true), || None);
        assert!(reveal_main_after_picker_cancel(true, open, true, true, true));
    }

    #[test]
    fn active_or_pending_recordings_never_park_the_camera_preview() {
        assert!(camera_preview_can_be_parked(Phase::Idle));
        assert!(!camera_preview_can_be_parked(Phase::Starting));
        assert!(!camera_preview_can_be_parked(Phase::Recording {
            paused: false,
        }));
        assert!(!camera_preview_can_be_parked(Phase::Recording {
            paused: true,
        }));
        assert!(!camera_preview_can_be_parked(Phase::Stopping));
    }

    #[test]
    fn pinned_window_never_falls_back_to_another_target() {
        let selected = "41".parse::<scap_targets::WindowId>().unwrap();
        let other = "42".parse::<scap_targets::WindowId>().unwrap();

        assert!(pinned_window_resolution_matches(None, None));
        assert!(pinned_window_resolution_matches(None, Some(&other)));
        assert!(pinned_window_resolution_matches(
            Some(&selected),
            Some(&selected)
        ));
        assert!(!pinned_window_resolution_matches(Some(&selected), None));
        assert!(!pinned_window_resolution_matches(
            Some(&selected),
            Some(&other)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_secondary_overlay_does_not_cover_the_primary_display() {
        use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

        for capture_scale in [1., 1.5, 2.] {
            let primary = target_overlay_window_bounds(
                LogicalBounds::new(LogicalPosition::new(0., 0.), LogicalSize::new(3840., 2160.)),
                capture_scale,
            );
            let secondary = target_overlay_window_bounds(
                LogicalBounds::new(
                    LogicalPosition::new(3840., 0.),
                    LogicalSize::new(1920., 1080.),
                ),
                capture_scale,
            );

            assert_eq!(primary.origin, point(px(0.), px(0.)));
            assert_eq!(secondary.origin.x, primary.size.width);
            assert_eq!(secondary.origin.y, px(0.));
            assert!(!secondary.contains(&primary.center()));
            assert_eq!(secondary.size.width * 2., primary.size.width);
            assert_eq!(secondary.size.height * 2., primary.size.height);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_x11_monitor_work_area_is_that_monitor_in_points() {
        let bounds = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        };
        // 1x: a monitor to the right of the primary keeps its place and size.
        assert_eq!(
            x11_points(bounds(1920., 0., 1280., 1024.), 3200, px(3200.)),
            Some(bounds(1920., 0., 1280., 1024.))
        );
        // 2x: the X screen is 3200 px across, 1600 points.
        assert_eq!(
            x11_points(bounds(1920., 0., 1280., 1024.), 3200, px(1600.)),
            Some(bounds(960., 0., 640., 512.))
        );
        assert_eq!(x11_points(bounds(0., 0., 10., 10.), 0, px(100.)), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_x11_work_area_leaves_out_the_panels() {
        let bounds = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        };
        let monitor = bounds(0., 0., 1920., 1080.);
        // A 30 px panel along the bottom.
        assert_eq!(
            clear_of_panels(monitor, bounds(0., 0., 1920., 1050.)),
            bounds(0., 0., 1920., 1050.)
        );
        // A work area that would leave less than half, or none, is not taken.
        assert_eq!(
            clear_of_panels(monitor, bounds(0., 0., 1920., 400.)),
            monitor
        );
        assert_eq!(
            clear_of_panels(monitor, bounds(0., 2000., 1920., 1050.)),
            monitor
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_overlay_bounds_preserve_offset_and_negative_display_coordinates() {
        use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

        for (position, capture_scale, expected_origin, expected_size) in [
            ((5120., 258.), 2., (2560., 129.), (960., 540.)),
            ((-1920., 180.), 1.5, (-1280., 120.), (1280., 720.)),
            ((0., -1080.), 1., (0., -1080.), (1920., 1080.)),
            ((-1920., -1080.), 2., (-960., -540.), (960., 540.)),
        ] {
            let bounds = target_overlay_window_bounds(
                LogicalBounds::new(
                    LogicalPosition::new(position.0, position.1),
                    LogicalSize::new(1920., 1080.),
                ),
                capture_scale,
            );

            assert_eq!(
                bounds.origin,
                point(px(expected_origin.0), px(expected_origin.1))
            );
            assert_eq!(bounds.size, size(px(expected_size.0), px(expected_size.1)));
        }
    }

    #[test]
    fn kept_overlays_change_level_between_screenshot_and_recording_pickers() {
        assert!(rearm_changes_level(Mode::Screenshot, Mode::Studio));
        assert!(rearm_changes_level(Mode::Screenshot, Mode::Instant));
        assert!(rearm_changes_level(Mode::Studio, Mode::Screenshot));
        assert!(!rearm_changes_level(Mode::Screenshot, Mode::Screenshot));
        assert!(!rearm_changes_level(Mode::Studio, Mode::Instant));
    }

    #[test]
    fn area_screenshots_reopen_the_overlays_instead_of_inheriting_a_selection() {
        assert!(reopens_overlays(
            None,
            TargetType::Area,
            Mode::Screenshot,
            false
        ));
        assert!(reopens_overlays(
            Some(TargetType::Display),
            TargetType::Area,
            Mode::Studio,
            false,
        ));
        assert!(reopens_overlays(
            Some(TargetType::Area),
            TargetType::Area,
            Mode::Screenshot,
            false,
        ));

        assert!(!reopens_overlays(
            Some(TargetType::Area),
            TargetType::Area,
            Mode::Studio,
            false,
        ));
        assert!(!reopens_overlays(
            Some(TargetType::Area),
            TargetType::Area,
            Mode::Instant,
            false,
        ));
        assert!(!reopens_overlays(
            Some(TargetType::Display),
            TargetType::Display,
            Mode::Screenshot,
            false,
        ));
        assert!(!reopens_overlays(
            Some(TargetType::Window),
            TargetType::Window,
            Mode::Screenshot,
            false,
        ));
    }

    #[test]
    fn rearming_an_area_replaces_the_committed_outline_but_keeps_an_editable_crop() {
        for mode in [Mode::Studio, Mode::Instant] {
            for committed in [false, true] {
                assert_eq!(
                    reopens_overlays(Some(TargetType::Area), TargetType::Area, mode, committed),
                    committed
                );
            }
        }
    }

    fn title_rule(title: &str) -> WindowExclusion {
        WindowExclusion {
            window_title: Some(title.to_string()),
            ..Default::default()
        }
    }

    /// The canonical titles are `CapWindowId::title()`
    /// (`src-tauri/src/windows.rs:1030-1046`), verbatim. Getting one wrong is
    /// silent: the rule simply never matches and the window lands in the
    /// recording.
    ///
    /// The table's *coverage* of every `AppWindows` handle is enforced by the
    /// compiler instead -- [`own_windows`] destructures the struct, so a new
    /// window field does not compile until it is walked or explicitly skipped.
    #[test]
    fn own_window_titles_match_cap_window_id() {
        let expected = [
            (OwnWindow::Main, "Cap"),
            (OwnWindow::Settings, "Cap Settings"),
            (OwnWindow::Controls, "Cap Recording Controls"),
            (OwnWindow::Camera, "Cap Camera"),
            (OwnWindow::ModeSelect, "Cap Mode Selection"),
            (OwnWindow::Teleprompter, "Cap Teleprompter"),
            (OwnWindow::TargetSelect, "Cap Target Select"),
            (OwnWindow::Editor, "Cap Editor"),
            (OwnWindow::ScreenshotEditor, "Cap Screenshot Editor"),
            (OwnWindow::Onboarding, "Welcome to Cap"),
            (OwnWindow::Notes, "Cap Notes"),
            (OwnWindow::MeetingSetup, "Cap Meeting Setup"),
            (OwnWindow::MeetingPrompt, "Cap Meeting Prompt"),
            (OwnWindow::MeetingIndicator, "Cap Meeting Indicator"),
        ];
        assert_eq!(OwnWindow::ALL.len(), expected.len());
        for (kind, title) in expected {
            assert_eq!(kind.title(), title, "{kind:?}");
            assert!(OwnWindow::ALL.contains(&kind), "{kind:?} missing from ALL");
        }
    }

    /// How the table lines up with `DEFAULT_EXCLUDED_WINDOW_TITLES`
    /// (`general_settings.rs:104-114`): the defaults name three windows this
    /// app does not have, and four of ours are deliberately not in the defaults
    /// -- "Cap Target Select" carries a comment over there explaining why it
    /// must not be added (a Windows ghost-overlay bug), and the editors and
    /// onboarding are simply not excluded by default.
    #[test]
    fn default_exclusion_titles_line_up_with_the_table() {
        let ours: Vec<&str> = OwnWindow::ALL.iter().map(|kind| kind.title()).collect();

        let shared: Vec<&&str> = DEFAULT_EXCLUDED_WINDOW_TITLES
            .iter()
            .filter(|title| ours.contains(title))
            .collect();
        assert_eq!(
            shared,
            vec![
                &"Cap",
                &"Cap Settings",
                &"Cap Recording Controls",
                &"Cap Camera",
                &"Cap Mode Selection",
                &"Cap Teleprompter",
            ]
        );

        let defaults_without_a_window: Vec<&&str> = DEFAULT_EXCLUDED_WINDOW_TITLES
            .iter()
            .filter(|title| !ours.contains(title))
            .collect();
        assert_eq!(
            defaults_without_a_window,
            vec![
                &"Cap Window Capture Occluder",
                &"Cap Capture Area",
                &"Cap Recordings Overlay",
            ]
        );

        let windows_without_a_default: Vec<OwnWindow> = OwnWindow::ALL
            .into_iter()
            .filter(|kind| !DEFAULT_EXCLUDED_WINDOW_TITLES.contains(&kind.title()))
            .collect();
        assert_eq!(
            windows_without_a_default,
            vec![
                OwnWindow::TargetSelect,
                OwnWindow::Editor,
                OwnWindow::ScreenshotEditor,
                OwnWindow::Onboarding,
                OwnWindow::Notes,
                OwnWindow::MeetingSetup,
                OwnWindow::MeetingPrompt,
                OwnWindow::MeetingIndicator,
            ]
        );
    }

    /// The rule list a start builds (`recording.rs:1879-1904`) resolved against
    /// our own windows: the defaults cover main, settings, the bar, mode select
    /// and the teleprompter in both modes, and the camera bubble in Studio only
    /// -- `filter_for_instant_mode` drops that rule for Instant, where the
    /// bubble has to be burned into the capture.
    #[test]
    fn defaults_exclude_our_windows_with_the_instant_camera_carve_out() {
        let studio = own_window_exclusion_rules(default_excluded_windows(), RecordingMode::Studio);
        assert_eq!(
            excluded_own_windows(&studio),
            vec![
                OwnWindow::Main,
                OwnWindow::Settings,
                OwnWindow::Controls,
                OwnWindow::Camera,
                OwnWindow::ModeSelect,
                OwnWindow::Teleprompter,
                OwnWindow::MeetingPrompt,
                OwnWindow::MeetingIndicator,
            ]
        );

        let instant =
            own_window_exclusion_rules(default_excluded_windows(), RecordingMode::Instant);
        assert_eq!(
            excluded_own_windows(&instant),
            vec![
                OwnWindow::Main,
                OwnWindow::Settings,
                OwnWindow::Controls,
                OwnWindow::ModeSelect,
                OwnWindow::Teleprompter,
                OwnWindow::MeetingPrompt,
                OwnWindow::MeetingIndicator,
            ]
        );
    }

    /// `teleprompter_exclusion` is appended whatever the settings say
    /// (`recording.rs:1891-1900`), and never twice.
    #[test]
    fn the_teleprompter_rule_is_always_present_and_never_duplicated() {
        let from_nothing = own_window_exclusion_rules(Vec::new(), RecordingMode::Instant);
        let always = vec![
            title_rule("Cap Teleprompter"),
            title_rule("Cap Meeting Prompt"),
            title_rule("Cap Meeting Indicator"),
        ];
        assert_eq!(from_nothing, always);
        assert_eq!(
            excluded_own_windows(&from_nothing),
            vec![
                OwnWindow::Teleprompter,
                OwnWindow::MeetingPrompt,
                OwnWindow::MeetingIndicator,
            ]
        );

        let already_configured = own_window_exclusion_rules(always.clone(), RecordingMode::Studio);
        assert_eq!(already_configured, always);
    }

    /// Our own windows are matched on title *alone*
    /// (`matches_window_title` feeds `None, None, Some(title)`), so rules that
    /// need a bundle id or an owner name can only ever match another process's
    /// windows -- including the owner+title pairing, which requires both halves.
    #[test]
    fn rules_that_need_more_than_a_title_never_match_our_windows() {
        let by_identity = vec![
            WindowExclusion {
                bundle_identifier: Some("so.cap.desktop".to_string()),
                ..Default::default()
            },
            WindowExclusion {
                owner_name: Some("Cap".to_string()),
                ..Default::default()
            },
            WindowExclusion {
                owner_name: Some("Cap".to_string()),
                window_title: Some("Cap".to_string()),
                ..Default::default()
            },
        ];
        assert!(excluded_own_windows(&by_identity).is_empty());
    }

    #[test]
    fn content_protection_skips_the_camera_and_follows_the_mode() {
        let studio = own_window_exclusion_rules(default_excluded_windows(), RecordingMode::Studio);
        assert_eq!(
            content_protection_targets(&studio),
            vec![
                OwnWindow::Main,
                OwnWindow::Settings,
                #[cfg(not(target_os = "macos"))]
                OwnWindow::Controls,
                OwnWindow::ModeSelect,
                OwnWindow::Teleprompter,
                OwnWindow::MeetingPrompt,
                OwnWindow::MeetingIndicator,
            ]
        );

        let instant =
            own_window_exclusion_rules(default_excluded_windows(), RecordingMode::Instant);
        assert_eq!(
            content_protection_targets(&instant),
            content_protection_targets(&studio),
            "the instant carve-out only ever concerns the camera window"
        );

        assert!(camera_content_protected(RecordingMode::Studio));
        assert!(!camera_content_protected(RecordingMode::Instant));

        // A user who empties the list still gets the teleprompter protected,
        // the way `window_capture_excluded` short-circuits on its title.
        let emptied = own_window_exclusion_rules(Vec::new(), RecordingMode::Studio);
        assert_eq!(
            content_protection_targets(&emptied),
            vec![
                OwnWindow::Teleprompter,
                OwnWindow::MeetingPrompt,
                OwnWindow::MeetingIndicator,
            ]
        );
    }

    /// `repositionCameraForWindow` (`target-select-overlay.tsx:125-162`): the
    /// bubble lands one 16px padding in from the window's bottom-right corner,
    /// in global coordinates, and a window that cannot hold it plus a padding
    /// on each side is left alone.
    #[test]
    fn the_camera_parks_in_the_window_corner() {
        let window = AreaRect {
            x: 100.,
            y: 50.,
            width: 800.,
            height: 600.,
        };

        // Primary display (origin 0,0): 100+800-320-16, 50+600-240-16.
        assert_eq!(
            camera_park_position((0., 0.), window, (320., 240.)),
            Some((564., 394.))
        );

        // A window on a display to the right carries that display's origin.
        assert_eq!(
            camera_park_position((1920., 0.), window, (320., 240.)),
            Some((2484., 394.))
        );

        // Fractional geometry is rounded, the way `Math.round` rounds it.
        assert_eq!(
            camera_park_position((0.4, 0.), window, (320.3, 240.)),
            Some((564., 394.))
        );
        assert_eq!(
            camera_park_position((-1920.5, 0.), window, (320., 240.)),
            Some((-1356., 394.))
        );

        // Exactly one padding on each side still fits; one point more does not.
        let snug = AreaRect {
            x: 0.,
            y: 0.,
            width: 352.,
            height: 272.,
        };
        assert_eq!(
            camera_park_position((0., 0.), snug, (320., 240.)),
            Some((16., 16.))
        );
        assert_eq!(camera_park_position((0., 0.), snug, (321., 240.)), None);
        assert_eq!(camera_park_position((0., 0.), snug, (320., 241.)), None);
    }

    #[test]
    fn area_camera_keeps_toolbar_height_and_restores_the_original_scale() {
        let crop = AreaRect {
            x: 100.,
            y: 50.,
            width: 800.,
            height: 600.,
        };
        assert_eq!(
            camera_area_bounds((0., 0.), crop, (320., 376.)),
            Some(AreaRect {
                x: 640.,
                y: 334.,
                width: 244.,
                height: 300.,
            })
        );
        assert_eq!(
            camera_area_bounds(
                (0., 0.),
                AreaRect {
                    width: 1200.,
                    height: 1000.,
                    ..crop
                },
                (320., 376.)
            ),
            Some(AreaRect {
                x: 964.,
                y: 658.,
                width: 320.,
                height: 376.,
            })
        );
    }

    #[test]
    fn area_camera_preserves_landscape_and_portrait_content_aspects() {
        let crop = AreaRect {
            x: 100.,
            y: 50.,
            width: 600.,
            height: 400.,
        };
        assert_eq!(
            camera_area_bounds((0., 0.), crop, (320., 236.)),
            Some(AreaRect {
                x: 540.,
                y: 297.,
                width: 144.,
                height: 137.,
            })
        );
        assert_eq!(
            camera_area_bounds((0., 0.), crop, (180., 376.)),
            Some(AreaRect {
                x: 603.,
                y: 234.,
                width: 81.,
                height: 200.,
            })
        );
    }

    #[test]
    fn area_camera_uses_the_minimum_size_and_requires_room_beyond_both_insets() {
        let crop = AreaRect {
            x: 0.,
            y: 0.,
            width: 200.,
            height: 200.,
        };
        assert_eq!(
            camera_area_bounds((0., 0.), crop, (320., 376.)),
            Some(AreaRect {
                x: 84.,
                y: 28.,
                width: 100.,
                height: 156.,
            })
        );
        assert_eq!(
            camera_area_bounds(
                (0., 0.),
                AreaRect {
                    width: 132.,
                    ..crop
                },
                (320., 376.)
            ),
            None
        );
        assert_eq!(
            camera_area_bounds(
                (0., 0.),
                AreaRect {
                    height: 188.,
                    ..crop
                },
                (320., 376.)
            ),
            None
        );
    }

    #[test]
    fn area_camera_position_preserves_the_display_origin() {
        let crop = AreaRect {
            x: 100.,
            y: 50.,
            width: 800.,
            height: 600.,
        };
        assert_eq!(
            camera_area_bounds((-1920.5, -1080.25), crop, (320., 376.)),
            Some(AreaRect {
                x: -1280.5,
                y: -746.25,
                width: 244.,
                height: 300.,
            })
        );
    }
}
