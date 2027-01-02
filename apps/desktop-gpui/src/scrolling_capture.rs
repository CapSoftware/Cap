//! The area picker draws the region; [`claim`] takes the area it hands to
//! `take_screenshot` while a scrolling capture is armed. Every panel sits
//! around the region and never over it, and the backdrop and preview let
//! the mouse through, so the scroll wheel reaches the app underneath.
//!
//! Linux is left out until its panels can let the mouse through.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    App, AppContext as _, Context, FontWeight, Global, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, RenderImage, StatefulInteractiveElement as _, Styled as _, Task,
    Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, img, point,
    prelude::FluentBuilder as _, px, size,
};
use scap_targets::DisplayId;

use crate::{
    app_windows,
    i18n::tr,
    main_window::TargetType,
    platform,
    scroll_stitch::{AnyDirection, Frame, Step},
    target_overlay::AreaRect,
    theme::LocaleFont as _,
};

const AUTO_ONLY: bool = cfg!(target_os = "macos");

pub const HOTKEY: &str = "scrollingCapture";

const LARGE_LINES: usize = 20_000;
const MAX_BYTES: usize = 640 * 1024 * 1024;
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// How long one Wayland frame request may take before it counts as lost.
#[cfg(target_os = "linux")]
const WAYLAND_GRAB_TIMEOUT: Duration = Duration::from_secs(3);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(50);
const UI_TICK: Duration = Duration::from_millis(50);
const SLOW_DOWN_HOLD: Duration = Duration::from_millis(900);
const CALM_FRAMES: u32 = 3;
const LOST_PROMPT_DELAY: Duration = Duration::from_millis(250);
/// Done leaves everything on screen this long, then clears it in one frame,
/// as the reference does (about 160 ms after the mouse-up).
const DONE_HOLD: Duration = Duration::from_millis(95);
const FIRST_GRAB_WAIT: Duration = Duration::from_millis(500);
const FAILED_GRABS_SHOWN: u32 = 30;

const BAR_HEIGHT: f32 = 44.;
const BAR_PADDING: f32 = 6.;
const BAR_GAP: f32 = 2.;
const BAR_BUTTON_HEIGHT: f32 = 30.;
const BAR_TEXT: f32 = 13.;
const COUNTER_ROW: f32 = 26.;
/// "Slow down a little" sits on the region with the pointer near its
/// lower-left, as measured in the reference.
const SLOW_DOWN_SIZE: (f32, f32) = (212., 50.);
const SLOW_DOWN_ANCHOR: (f64, f64) = (35., 38.);
pub(crate) const OVERLAY_FADE: Duration = Duration::from_millis(155);
pub(crate) const OVERLAY_EASE: (f32, f32, f32, f32) = (0.42, 0., 0.58, 1.);
const PICKER_HANDOFF: Duration = Duration::from_millis(250);
const PICKER_PLACEMENT: Duration = Duration::from_millis(150);
/// The preview fades in on the curve fitted to the reference clip.
const PREVIEW_FADE: Duration = Duration::from_millis(387);
const PREVIEW_EASE: (f32, f32, f32, f32) = (0.68, 0.08, 0.33, 1.);
const PREVIEW_WIDTH: f32 = 300.;
const PREVIEW_GAP: f32 = 10.;
const PREVIEW_MIN_HEIGHT: f32 = 120.;
const STATUS_HEIGHT: f32 = 30.;
const STATUS_GAP: f32 = 12.;
/// The screenshot editor renders through wgpu's default limits, whose
/// largest texture side is 8192, so a longer capture opens in the system
/// viewer instead of failing in the editor.
const EDITOR_MAX_SIDE: u32 = 8192;
pub(crate) const MIN_SIDE: f64 = 16.;

pub(crate) fn too_large_for_editor(bundle: &std::path::Path) -> Option<std::path::PathBuf> {
    let image = bundle.join("original.png");
    let (width, height) = image::image_dimensions(&image).ok()?;
    (width.max(height) > EDITOR_MAX_SIDE).then_some(image)
}

const IN_REGION_PANELS: bool = cfg!(target_os = "macos");

static PICKER_ARMED: AtomicBool = AtomicBool::new(false);
static FADE_CLOCK: Mutex<Option<FadeClock>> = Mutex::new(None);
/// Set while a started session's dim replaces the picker's.
static HANDING_OFF: AtomicBool = AtomicBool::new(false);
static FROM_LINK: AtomicBool = AtomicBool::new(false);

/// Linux needs panels the mouse goes through and a region the backdrop
/// leaves open: X11 shapes, or on Wayland input regions, with the panels
/// anchored to a backdrop that fills its display.
pub fn supported() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    ))
}

/// Auto-scroll posts wheel events: CGEvent on macOS, XTest on X11. Wayland
/// lets no app post them without the RemoteDesktop portal.
fn auto_scroll_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        !cap_recording::screenshot::uses_wayland_portal()
    }
    #[cfg(not(target_os = "linux"))]
    {
        cfg!(any(target_os = "macos", target_os = "windows"))
    }
}

/// macOS grabs frames from beneath the panels; Windows relies on capture
/// exclusion, which remote and streamed desktops and builds before 19041 lack.
fn panels_excluded_from_frames() -> bool {
    #[cfg(target_os = "windows")]
    {
        platform::capture_exclusion_available()
    }
    #[cfg(not(target_os = "windows"))]
    {
        IN_REGION_PANELS
    }
}

pub fn start(cx: &mut App) {
    if !supported() {
        tracing::info!("scrolling capture is not available on this platform");
        return;
    }
    if cx.has_global::<SessionWindows>() {
        tracing::info!("a scrolling capture is already running");
        return;
    }
    choose_area(cx);
}

/// The picker's fade starts on its first frame drawn on screen: it draws
/// one while still hidden.
#[derive(Clone, Copy)]
enum FadeClock {
    /// Armed; holds the first frame drawn, if any.
    Waiting(Option<Instant>),
    /// On screen; the next frame starts the fade.
    Placed,
    Since(Instant),
}

fn choose_area(cx: &mut App) {
    #[cfg(target_os = "macos")]
    clear_window_pick();
    FROM_LINK.store(false, Ordering::Release);
    tracing::info!("scrolling capture: choose the area");
    app_windows::arm_screenshot_picker(TargetType::Area, cx);
    PICKER_ARMED.store(true, Ordering::Release);
    if let Ok(mut clock) = FADE_CLOCK.lock() {
        *clock = Some(FadeClock::Waiting(None));
    }
}

pub(crate) fn picker_placed() {
    if let Ok(mut clock) = FADE_CLOCK.lock()
        && matches!(*clock, Some(FadeClock::Waiting(_)))
    {
        *clock = Some(FadeClock::Placed);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn capture_pending(cx: &App) -> bool {
    picker_armed() || cx.has_global::<SessionWindows>()
}

pub(crate) fn picker_armed() -> bool {
    PICKER_ARMED.load(Ordering::Acquire) || HANDING_OFF.load(Ordering::Acquire)
}

/// A hand-off already under way belongs to the capture: it ends in
/// [`end_handoff`], which shows the capture's panels.
pub(crate) fn disarm_picker() {
    PICKER_ARMED.store(false, Ordering::Release);
}

pub(crate) fn claim(target: &ScreenCaptureTarget, cx: &mut App) -> bool {
    // A second click while the picker hands over belongs to the session.
    if HANDING_OFF.load(Ordering::Acquire) {
        return true;
    }
    // Any other screenshot now would hold the scrolling capture's dim and
    // controls, which stay visible to screen captures on macOS.
    if cx.has_global::<SessionWindows>() {
        tracing::info!("screenshot refused while a scrolling capture runs");
        close_other_picker(cx);
        return true;
    }
    if !PICKER_ARMED.swap(false, Ordering::AcqRel) {
        return false;
    }
    if !matches!(target, ScreenCaptureTarget::Area { .. }) {
        return false;
    }
    begin_in(target.clone(), Phase::Capturing, cx);
    true
}

/// Closing a picker gives up the global Escape, which the running capture
/// still needs.
fn close_other_picker(cx: &mut App) {
    if app_windows::prepare_for_screenshot_capture(cx) {
        platform::register_escape_hotkey();
    }
}

/// The target's pixels per point: X11 capture bounds are physical pixels,
/// at the scale the pickers read from the main window. 1 elsewhere.
fn target_scale(cx: &mut App) -> f64 {
    #[cfg(target_os = "linux")]
    {
        let main = cx.global::<app_windows::AppWindows>().main;
        main.update(cx, |_, window, _| {
            f64::from(crate::target_overlay::capture_scale_factor(window))
        })
        .unwrap_or(1.)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        1.
    }
}

pub fn begin(target: ScreenCaptureTarget, cx: &mut App) {
    #[cfg(target_os = "macos")]
    clear_window_pick();
    FROM_LINK.store(false, Ordering::Release);
    begin_in(target, Phase::Capturing, cx);
}

pub fn begin_for_link(target: ScreenCaptureTarget, start_now: bool, cx: &mut App) {
    if !supported() {
        tracing::info!("scrolling capture is not available on this platform");
        return;
    }
    #[cfg(target_os = "macos")]
    clear_window_pick();
    let phase = if start_now && !cfg!(target_os = "macos") {
        Phase::Capturing
    } else {
        Phase::Ready
    };
    let running = cx.has_global::<SessionWindows>();
    begin_in(target, phase, cx);
    // A capture already running refused this request and keeps its own
    // choice.
    if !running {
        FROM_LINK.store(cx.has_global::<SessionWindows>(), Ordering::Release);
    }
}

fn begin_in(target: ScreenCaptureTarget, phase: Phase, cx: &mut App) {
    disarm_picker();
    let region = match &target {
        ScreenCaptureTarget::Area { screen, bounds } if supported() => {
            Region::resolve(screen, bounds, target_scale(cx))
        }
        _ => None,
    };
    let target = match &region {
        Some(region) if region.scale != 1. => region.snapped(target),
        _ => target,
    };
    if cx.has_global::<SessionWindows>() {
        tracing::info!("a scrolling capture is already running");
        close_other_picker(cx);
        return;
    }
    match region {
        // The picker closes once the session's dim is on screen, so the
        // screen never shows a frame without one.
        Some(region) => {
            let first = first_frame(&region, cx);
            // The backdrop ends it from its first frame on screen.
            HANDING_OFF.store(true, Ordering::Release);
            #[cfg(target_os = "windows")]
            hide_pickers_from_frames(cx);
            open(region, target, phase, first, cx);
            if let Some(session) = cx
                .try_global::<SessionWindows>()
                .map(|windows| windows.session.clone())
            {
                hold_desktop_icons(cx);
                session.update(cx, |session, _| session.holds_bar = true);
                crate::controls_window::hold_for_scrolling(true, cx);
            }
            if !cx.has_global::<SessionWindows>() {
                HANDING_OFF.store(false, Ordering::Release);
                app_windows::prepare_for_screenshot_capture(cx);
                return;
            }
            cx.spawn(async move |cx| {
                cx.background_executor().timer(PICKER_HANDOFF).await;
                cx.update(end_handoff);
            })
            .detach();
        }
        None => {
            app_windows::prepare_for_screenshot_capture(cx);
            tracing::error!("scrolling capture needs an area on an available display");
            app_windows::screenshot_finished(
                Default::default(),
                None,
                false,
                None,
                crate::capture_overlay::CaptureOptions::default(),
                Vec::new(),
                cx,
            );
        }
    }
}

/// The region as it is beneath the picker when Start is pressed: the picker
/// leaves it clear, and Cap's own panels do not exist yet.
#[cfg(target_os = "macos")]
fn first_frame(region: &Region, cx: &mut App) -> Option<Frame> {
    let picker = cx
        .global::<app_windows::AppWindows>()
        .overlays
        .iter()
        .find(|(display, _)| *display == region.display)
        .map(|(_, handle)| *handle)?;
    let number = picker
        .update(cx, |_, window, _| platform::window_number(window))
        .ok()
        .flatten()?;
    let excluded: Vec<u32> = crate::overlay_backdrop::controls_window()
        .into_iter()
        .collect();
    mac::grab_below(region.global(), u32::try_from(number).ok()?, &excluded)?.into_frame()
}

#[cfg(not(target_os = "macos"))]
fn first_frame(_region: &Region, _cx: &mut App) -> Option<Frame> {
    None
}

fn end_handoff(cx: &mut App) {
    if !HANDING_OFF.swap(false, Ordering::AcqRel) {
        return;
    }
    // The capture's panels show and the picker goes in one turn, so the
    // window server swaps them on the same refresh.
    let shown = cx
        .try_global::<SessionWindows>()
        .map(|windows| windows.clear_until_handoff.clone())
        .unwrap_or_default();
    let pickers: Vec<gpui::AnyWindowHandle> = cx
        .global::<app_windows::AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| (*handle).into())
        .collect();
    for (handles, clear) in [(shown, false), (pickers, true)] {
        for handle in handles {
            if let Some(native) = handle
                .update(cx, |_, window, _| platform::native_window(window))
                .ok()
                .flatten()
            {
                platform::set_panel_clear(&native, clear);
            }
        }
    }
    app_windows::prepare_for_screenshot_capture(cx);
    // Closing the picker released Escape, which the session needs.
    if cx.has_global::<SessionWindows>() {
        platform::register_escape_hotkey();
    }
}

/// Windows grabs frames from the screen as shown, and a slow renderer can
/// still be opening the capture's panels when the first frames are taken, so
/// the picker leaves the frames as soon as it hands over: its hover fill
/// would otherwise be stitched in.
#[cfg(target_os = "windows")]
fn hide_pickers_from_frames(cx: &mut App) {
    let pickers: Vec<gpui::AnyWindowHandle> = cx
        .global::<app_windows::AppWindows>()
        .overlays
        .iter()
        .map(|(_, handle)| (*handle).into())
        .collect();
    for handle in pickers {
        if let Some(native) = handle
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten()
        {
            platform::set_window_capture_hidden(&native, true);
        }
    }
}

/// The picker's dim for a scrolling capture fades in from its first frame,
/// where a plain area capture's appears at once. `None` once the fade is
/// over. macOS fades the whole window in through the window server instead.
pub(crate) fn picker_dim_progress() -> Option<f32> {
    if cfg!(target_os = "macos") || HANDING_OFF.load(Ordering::Acquire) {
        return None;
    }
    let since = {
        let mut clock = FADE_CLOCK.lock().ok()?;
        let state = clock.as_mut()?;
        let now = Instant::now();
        match *state {
            FadeClock::Since(since) => since,
            FadeClock::Placed => {
                *state = FadeClock::Since(now);
                now
            }
            FadeClock::Waiting(first) => {
                let first = first.unwrap_or(now);
                if now.duration_since(first) < PICKER_PLACEMENT {
                    *state = FadeClock::Waiting(Some(first));
                    return Some(0.);
                }
                *state = FadeClock::Since(now);
                now
            }
        }
    };
    let t = since.elapsed().as_secs_f32() / OVERLAY_FADE.as_secs_f32();
    (t < 1.).then(|| ease(t, OVERLAY_EASE))
}

/// A CSS-style cubic bezier through (0,0) and (1,1).
fn ease(t: f32, (x1, y1, x2, y2): (f32, f32, f32, f32)) -> f32 {
    let t = t.clamp(0., 1.);
    let curve = |u: f32, a: f32, b: f32| {
        let v = 1. - u;
        3. * v * v * u * a + 3. * v * u * u * b + u * u * u
    };
    let (mut low, mut high) = (0f32, 1f32);
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        if curve(mid, x1, x2) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    curve((low + high) / 2., y1, y2)
}

pub(crate) const DIM: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 0.,
    a: 0.5,
};

const HANDLE_ARM: f32 = 16.;
const HANDLE_THICKNESS: f32 = 3.;
const HANDLE_OUTSET: f32 = 2.;
const CONTROLS_GAP: f32 = 20.;

pub(crate) fn handle_knob(
    corner: bool,
    horizontal: bool,
    west: bool,
    north: bool,
    grab: f32,
) -> gpui::Div {
    let white = gpui::hsla(0., 0., 1., 1.);
    let (arm, thick, out) = (HANDLE_ARM, HANDLE_THICKNESS, HANDLE_OUTSET);
    let near = grab - out;
    let far = grab + out;
    let zone = div().absolute().inset_0();
    if corner {
        let x = if west { near } else { far - arm };
        let y = if north { near } else { far - thick };
        let vx = if west { near } else { far - thick };
        let vy = if north { near } else { far - arm };
        return zone
            .child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(arm))
                    .h(px(thick))
                    .bg(white),
            )
            .child(
                div()
                    .absolute()
                    .left(px(vx))
                    .top(px(vy))
                    .w(px(thick))
                    .h(px(arm))
                    .bg(white),
            );
    }
    if horizontal {
        let y = if north { near } else { far - thick };
        zone.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(y))
                .h(px(thick))
                .flex()
                .justify_center()
                .child(div().w(px(arm)).h(px(thick)).bg(white)),
        )
    } else {
        let x = if west { near } else { far - thick };
        zone.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(x))
                .w(px(thick))
                .flex()
                .flex_col()
                .justify_center()
                .child(div().w(px(thick)).h(px(arm)).bg(white)),
        )
    }
}

pub(crate) fn picker_hint_text(
    has_crop: bool,
    interacting: bool,
    window_available: bool,
) -> Option<&'static str> {
    if has_crop || interacting {
        return None;
    }
    #[cfg(target_os = "linux")]
    let window_available = window_available && !cap_recording::screenshot::uses_wayland_portal();
    Some(if window_available {
        tr::scrolling_capture::picker_hint()
    } else {
        tr::scrolling_capture::picker_hint_area()
    })
}

pub(crate) fn picker_hint(
    display: (f32, f32),
    usable_bottom: f32,
    text: &'static str,
    dark: bool,
) -> gpui::AnyElement {
    div()
        .absolute()
        .left_0()
        .w(px(display.0))
        .bottom(px(crate::capture_overlay::key_hint_bottom(
            display.1,
            usable_bottom,
        )))
        .flex()
        .justify_center()
        .child(crate::capture_overlay::picker_tip(
            dark,
            display.0,
            "icons/tile-scrolling.svg",
            text,
        ))
        .into_any_element()
}

pub(crate) fn picker_controls(
    crop: AreaRect,
    work_area: AreaRect,
    cx: &App,
    on_start: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    if crop.width < MIN_SIDE as f32 || crop.height < MIN_SIDE as f32 {
        return div().into_any_element();
    }
    let metrics = BarMetrics::measure(cx);
    let frame = bar_frame(crop, work_area, metrics.width);
    let primary = metrics
        .primary("scrolling-capture-start", start_label(), true)
        .on_click(on_start);
    let cancel = cancel_button().on_click(|_, _, cx| {
        cx.defer(|cx| {
            if PICKER_ARMED.load(Ordering::Acquire) {
                app_windows::dismiss_target_overlays(cx);
            }
        });
    });
    metrics
        .toolbar(tr::scrolling_capture::menu(), Some(cancel), None, primary)
        .absolute()
        .left(px(frame.x))
        .top(px(frame.y))
        .w(px(frame.width))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .into_any_element()
}

fn bar_frame(crop: AreaRect, work: AreaRect, width: f32) -> AreaRect {
    let crop = AreaRect {
        x: crop.x.round(),
        y: crop.y.round(),
        width: crop.width.round(),
        height: crop.height.round(),
    };
    let inset = 12.;
    let width = width.min((work.width - 2. * inset).max(1.));
    let height = BAR_HEIGHT;
    let left = work.x + inset;
    let top = work.y + inset;
    let bottom = work.y + work.height - inset;
    let below = crop.y + crop.height + CONTROLS_GAP;
    let above = crop.y - CONTROLS_GAP - height;
    let y = if below + height <= bottom {
        below
    } else if above >= top {
        above
    } else {
        (crop.y + crop.height).min(bottom) - CONTROLS_GAP - height
    };
    AreaRect {
        x: (crop.x + (crop.width - width) / 2.)
            .round()
            .clamp(left, (work.x + work.width - inset - width).max(left)),
        y: y.round().clamp(top, (bottom - height).max(top)),
        width,
        height,
    }
}

fn controls_top(y: f32, area_height: f32, height: f32, display_height: f32) -> f32 {
    let below = y + area_height + CONTROLS_GAP;
    let above = y - CONTROLS_GAP - height;
    if below + height <= display_height - 4. {
        below
    } else if above >= 4. {
        above
    } else {
        y + area_height - CONTROLS_GAP - height
    }
}

pub(crate) fn escape(cx: &mut App) -> bool {
    if !cx.has_global::<SessionWindows>() {
        return false;
    }
    cancel(cx);
    true
}

/// Rounded to whole points so every grab has the same pixel size.
#[derive(Clone, Debug, PartialEq)]
struct Region {
    display: DisplayId,
    display_bounds: Rect,
    local: Rect,
    /// The target's pixels per point: X11 targets are in physical pixels
    /// (its capture scale), everywhere else 1.
    scale: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn right(&self) -> f64 {
        self.x + self.width
    }

    fn bottom(&self) -> f64 {
        self.y + self.height
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    fn offset(self, by: Rect) -> Rect {
        Rect {
            x: by.x + self.x,
            y: by.y + self.y,
            ..self
        }
    }
}

impl Region {
    /// `scale` is the target's pixels per point (see [`Region::scale`]);
    /// the region itself is kept in points, where the panels are placed.
    fn resolve(
        display: &DisplayId,
        bounds: &scap_targets::bounds::LogicalBounds,
        scale: f64,
    ) -> Option<Self> {
        let found = scap_targets::Display::from_id(display)?;
        let logical = found.raw_handle().logical_bounds()?;
        let scale = if scale.is_finite() && scale > 0. {
            scale
        } else {
            1.
        };
        let display_bounds = Rect {
            x: logical.position().x() / scale,
            y: logical.position().y() / scale,
            width: logical.size().width() / scale,
            height: logical.size().height() / scale,
        };
        let local = Rect {
            x: (bounds.position().x() / scale).round(),
            y: (bounds.position().y() / scale).round(),
            width: (bounds.size().width() / scale).round(),
            height: (bounds.size().height() / scale).round(),
        };
        (local.width >= MIN_SIDE && local.height >= MIN_SIDE).then(|| Self {
            display: display.clone(),
            display_bounds,
            local,
            scale,
        })
    }

    /// `target` on the region's whole points, so a scaled capture grabs
    /// exactly what the backdrop leaves open and no edge of its dim.
    fn snapped(&self, target: ScreenCaptureTarget) -> ScreenCaptureTarget {
        match target {
            ScreenCaptureTarget::Area { screen, .. } => ScreenCaptureTarget::Area {
                screen,
                bounds: scap_targets::bounds::LogicalBounds::new(
                    scap_targets::bounds::LogicalPosition::new(
                        self.local.x * self.scale,
                        self.local.y * self.scale,
                    ),
                    scap_targets::bounds::LogicalSize::new(
                        self.local.width * self.scale,
                        self.local.height * self.scale,
                    ),
                ),
            },
            other => other,
        }
    }

    fn global(&self) -> Rect {
        self.local.offset(self.display_bounds)
    }
}

fn session_bar_frame(display: Rect, selection: Rect, work: Rect, width: f32) -> Rect {
    let frame = bar_frame(
        AreaRect {
            x: selection.x as f32,
            y: selection.y as f32,
            width: selection.width as f32,
            height: selection.height as f32,
        },
        AreaRect {
            x: (work.x - display.x) as f32,
            y: (work.y - display.y) as f32,
            width: work.width as f32,
            height: work.height as f32,
        },
        width,
    );
    Rect {
        x: f64::from(frame.x),
        y: f64::from(frame.y),
        width: f64::from(frame.width),
        height: f64::from(frame.height),
    }
}

fn controls_row(display: Rect, selection: Rect, min_width: f64) -> Rect {
    let widest = display.width - 8.;
    let width = selection.width.clamp(min_width.min(widest), widest);
    let x = (selection.x + (selection.width - width) / 2.)
        .clamp(4., (display.width - width - 4.).max(4.));
    let y = controls_top(
        selection.y as f32,
        selection.height as f32,
        BAR_HEIGHT,
        display.height as f32,
    ) as f64;
    Rect {
        x,
        y,
        width,
        height: BAR_HEIGHT as f64,
    }
}

fn preview_frame(display: Rect, selection: Rect) -> Option<(Rect, Side)> {
    let width = PREVIEW_WIDTH as f64;
    let gap = PREVIEW_GAP as f64;
    let height = selection
        .bottom()
        .max(PREVIEW_MIN_HEIGHT as f64)
        .min(display.height);
    let y = (selection.bottom() - height).max(0.);
    let right = selection.right() + gap;
    if right + width <= display.width - 4. {
        return Some((
            Rect {
                x: right,
                y,
                width,
                height,
            },
            Side::Right,
        ));
    }
    let left = selection.x - gap - width;
    (left >= 4.).then_some((
        Rect {
            x: left,
            y,
            width,
            height,
        },
        Side::Left,
    ))
}

/// `None` when the only place left is over the region and frames are not
/// grabbed from beneath the pill, which would put it in the image.
fn status_top(display: Rect, selection: Rect, controls: Rect, in_region: bool) -> Option<f64> {
    let gap = STATUS_GAP as f64;
    let height = STATUS_HEIGHT as f64;
    let clear_of = |top: f64, other: Rect| top + height <= other.y || top >= other.bottom();
    [
        selection.y - gap - height,
        controls.bottom() + gap,
        controls.y - gap - height,
    ]
    .into_iter()
    .find(|&top| {
        top >= 4.
            && top + height <= display.height - 4.
            && clear_of(top, selection)
            && clear_of(top, controls)
    })
    .or_else(|| in_region.then_some(4.))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

#[derive(Default)]
struct LostPrompt {
    lost_since: Option<Instant>,
    lost: u32,
    placed: u32,
    shown: bool,
    slow_down_since: Option<Instant>,
}

impl LostPrompt {
    fn see(&mut self, step: Step, too_fast: bool, now: Instant) {
        if step == Step::Lost {
            let since = *self.lost_since.get_or_insert(now);
            self.lost = self.lost.saturating_add(1);
            self.placed = 0;
            if !self.shown
                && self.lost >= CALM_FRAMES
                && now.saturating_duration_since(since) >= LOST_PROMPT_DELAY
            {
                self.shown = true;
                self.slow_down_since = too_fast.then_some(now);
            }
        } else {
            self.placed = self.placed.saturating_add(1);
            self.lost_since = None;
            self.lost = 0;
            if matches!(step, Step::Moved { .. }) || self.placed >= CALM_FRAMES {
                *self = Self::default();
            }
        }
    }

    fn slow_down(&self, now: Instant) -> bool {
        self.slow_down_since
            .is_some_and(|since| now.saturating_duration_since(since) < SLOW_DOWN_HOLD)
    }
}

#[derive(Default)]
struct Report {
    preview: Option<(u32, u32, Vec<u8>)>,
    preview_generation: u64,
    lines: usize,
    moved: bool,
    lost_prompt: LostPrompt,
    full: bool,
    cursor_outside: bool,
    auto_ended: bool,
    end: Option<AutoEnd>,
    grab_failed: bool,
    pointer: Option<(f64, f64)>,
}

struct Shared {
    stop: AtomicBool,
    auto: AtomicBool,
    /// The backdrop's window number: frames are grabbed from beneath it so
    /// the panels inside the region stay out of the image.
    below_window: std::sync::atomic::AtomicU32,
    /// Cap's panels (the bar sits inside a region as tall as the display):
    /// left out of the frames by number, as AppKit can order them beneath
    /// the backdrop once Cap is active.
    panels: Mutex<Vec<u32>>,
    backdrop_shown: AtomicBool,
    /// Wakes the UI as soon as a preview is ready, between its ticks.
    wake: flume::Sender<()>,
    report: Mutex<Report>,
}

#[derive(Default)]
struct Timings {
    grab_ms: Vec<f32>,
    stitch_ms: Vec<f32>,
    started: Option<Instant>,
    frames: usize,
    moved: usize,
    still: usize,
    lost: usize,
}

impl Timings {
    fn summary(&mut self) -> String {
        fn percentiles(values: &mut [f32]) -> (f32, f32, f32) {
            if values.is_empty() {
                return (0., 0., 0.);
            }
            values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let at = |share: usize| values[(values.len() * share / 100).min(values.len() - 1)];
            (at(50), at(95), values[values.len() - 1])
        }
        let seconds = self
            .started
            .map_or(0., |started| started.elapsed().as_secs_f32());
        let fps = if seconds > 0. {
            self.frames as f32 / seconds
        } else {
            0.
        };
        let grab = percentiles(&mut self.grab_ms);
        let stitch = percentiles(&mut self.stitch_ms);
        format!(
            "frames={} moved={} still={} lost={} seconds={seconds:.1} fps={fps:.1} grab_ms p50={:.2} p95={:.2} max={:.2} stitch_ms p50={:.2} p95={:.2} max={:.2}",
            self.frames,
            self.moved,
            self.still,
            self.lost,
            grab.0,
            grab.1,
            grab.2,
            stitch.0,
            stitch.1,
            stitch.2
        )
    }
}

/// Auto-Scroll's pacing: one scroll, then wait for the content to move and
/// settle before the next, so smooth-scrolling apps never pile up speed.
#[derive(Default)]
struct AutoScroll {
    posted_at: Option<Instant>,
    moved_since_post: bool,
    stuck: u32,
    lost_since: Option<Instant>,
    calm_since: Option<Instant>,
    /// The last step brought in blank rows or the page redrew since: wait
    /// for it to finish drawing.
    drawing: bool,
}

const AUTO_SETTLE: Duration = Duration::from_millis(700);
const AUTO_END_AFTER: u32 = 3;
const AUTO_LOST_LIMIT: Duration = Duration::from_secs(2);
/// After a step that brought in blank rows, the next waits until nothing has
/// moved or been redrawn for this long: pages draw content that scrolled in
/// a few frames late.
const AUTO_QUIET: Duration = Duration::from_millis(250);

impl AutoScroll {
    fn see(&mut self, step: Step, repainted: bool, drew_blank: bool, now: Instant) {
        match step {
            Step::Moved { .. } => {
                self.moved_since_post = true;
                self.stuck = 0;
                self.lost_since = None;
                self.calm_since = None;
                self.drawing |= drew_blank;
            }
            Step::Still => {
                self.lost_since = None;
                self.drawing |= repainted;
                let calm = if repainted {
                    *self.calm_since.insert(now)
                } else {
                    *self.calm_since.get_or_insert(now)
                };
                if self.moved_since_post
                    && (!self.drawing || now.duration_since(calm) >= AUTO_QUIET)
                {
                    self.posted_at = None;
                }
            }
            Step::Lost => {
                self.lost_since.get_or_insert(now);
                self.calm_since = None;
            }
            Step::Started | Step::Full => self.lost_since = None,
        }
        if let Some(posted) = self.posted_at
            && now.duration_since(posted) >= AUTO_SETTLE
        {
            if !self.moved_since_post {
                self.stuck += 1;
            }
            self.posted_at = None;
        }
    }

    fn ended(&self, now: Instant) -> bool {
        self.stuck >= AUTO_END_AFTER
            || self
                .lost_since
                .is_some_and(|lost| now.duration_since(lost) >= AUTO_LOST_LIMIT)
    }

    /// Never while the capture is lost: a browser drawing late shows blank
    /// frames, and scrolling on would carry the page past the capture's reach.
    fn may_post(&self) -> bool {
        self.posted_at.is_none() && self.lost_since.is_none()
    }

    fn posted(&mut self, now: Instant) {
        self.posted_at = Some(now);
        self.moved_since_post = false;
        self.drawing = false;
    }
}

/// Cap's own frames start once the backdrop is on screen and the picker
/// has gone, a frame later for the window server to catch up.
fn wait_for_backdrop(shared: &Shared) {
    let waiting = Instant::now();
    while (!shared.backdrop_shown.load(Ordering::Acquire) || HANDING_OFF.load(Ordering::Acquire))
        && waiting.elapsed() < FIRST_GRAB_WAIT
        && !shared.stop.load(Ordering::Acquire)
    {
        std::thread::sleep(Duration::from_millis(4));
    }
    std::thread::sleep(FRAME_INTERVAL);
}

#[cfg(target_os = "macos")]
fn process_while_grabbing<T: Send>(
    mut frames: impl Iterator<Item = T> + Send,
    mut process: impl FnMut(T),
) {
    let ran = std::thread::scope(|scope| {
        let (send, receive) = std::sync::mpsc::sync_channel(0);
        let source = &mut frames;
        let reader = std::thread::Builder::new()
            .name("scrolling-grab".into())
            .spawn_scoped(scope, move || {
                for frame in source {
                    if send.send(frame).is_err() {
                        break;
                    }
                }
            });
        if let Err(error) = reader {
            tracing::warn!("scrolling grab thread unavailable: {error}");
            return false;
        }
        receive.into_iter().for_each(&mut process);
        true
    });
    if !ran {
        frames.for_each(process);
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
struct ScrollPick {
    display: DisplayId,
    point: (f64, f64),
    window: u32,
}

#[cfg(target_os = "macos")]
static SCROLL_PICK: Mutex<Option<ScrollPick>> = Mutex::new(None);

#[cfg(target_os = "macos")]
pub(crate) fn pick_window(display: &DisplayId, point: (f32, f32), window: &scap_targets::WindowId) {
    if let Ok(mut pick) = SCROLL_PICK.lock() {
        *pick = window.to_string().parse().ok().map(|window| ScrollPick {
            display: display.clone(),
            point: (f64::from(point.0), f64::from(point.1)),
            window,
        });
    }
}

#[cfg(target_os = "macos")]
fn scroll_anchor(region: &Region, pick: Option<ScrollPick>) -> ((f64, f64), Option<u32>) {
    let r = region.local;
    let pick = pick.filter(|p| p.display == region.display && r.contains(p.point.0, p.point.1));
    let x = pick.as_ref().map_or(r.width / 2., |p| {
        (p.point.0 - r.x).clamp(r.width * 0.05, r.width * 0.95)
    });
    let y = pick.as_ref().map_or(r.height / 2., |p| {
        let clicked = p.point.1 - r.y;
        if (r.height * 0.2..r.height * 0.8).contains(&clicked) {
            clicked
        } else {
            r.height / 2.
        }
    });
    let global = region.global();
    ((global.x + x, global.y + y), pick.map(|p| p.window))
}

#[cfg(target_os = "macos")]
pub(crate) fn clear_window_pick() {
    if let Ok(mut pick) = SCROLL_PICK.lock() {
        *pick = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoEnd {
    Bottom,
    NoMovement,
    Lost,
    Full,
    GrabFailed,
    PostFailed,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoAction {
    Wait,
    Post(i32),
    End(AutoEnd),
}

#[cfg(target_os = "macos")]
enum AutoFrame {
    Ready(Frame),
    Bgra {
        data: core_foundation::data::CFData,
        width: u32,
        height: u32,
        stride: usize,
    },
}

#[cfg(target_os = "macos")]
impl AutoFrame {
    fn bgra(
        data: core_foundation::data::CFData,
        width: u32,
        height: u32,
        stride: usize,
    ) -> Option<Self> {
        let row = (width as usize).checked_mul(4)?;
        let last = (height as usize).checked_sub(1)?.checked_mul(stride)?;
        if row == 0 || stride < row || data.bytes().len() < last.checked_add(row)? {
            return None;
        }
        Some(Self::Bgra {
            data,
            width,
            height,
            stride,
        })
    }

    fn into_frame(self) -> Option<Frame> {
        match self {
            Self::Ready(frame) => Some(frame),
            Self::Bgra {
                data,
                width,
                height,
                stride,
            } => {
                let rgba = cap_gpui_kernels::scroll::opaque_rgba(
                    data.bytes(),
                    width as usize,
                    height as usize,
                    stride,
                )?;
                Frame::new(width, height, rgba)
            }
        }
    }
}

#[cfg(target_os = "macos")]
struct AutoCapture {
    height: f64,
    posted_at: Option<Instant>,
    started: Option<Instant>,
    quiet_since: Option<Instant>,
    stable_frames: u32,
    anchor: Vec<[u8; 3]>,
    moved: bool,
    lost: bool,
    step: Option<Step>,
}

#[cfg(target_os = "macos")]
impl AutoCapture {
    const COLUMNS: usize = 64;
    const ROWS: usize = 96;
    const QUIET: Duration = Duration::from_millis(120);
    const DRAW: Duration = Duration::from_millis(450);
    const RESPONSE: Duration = Duration::from_millis(1100);
    const LIMIT: Duration = Duration::from_secs(3);

    fn new(height: f64) -> Self {
        Self {
            height,
            posted_at: None,
            started: None,
            quiet_since: None,
            stable_frames: 0,
            anchor: Vec::new(),
            moved: false,
            lost: false,
            step: None,
        }
    }

    fn points(&self) -> i32 {
        (self.height * 0.19).round().clamp(2., 157.) as i32
    }

    fn posted(&mut self, now: Instant) {
        self.posted_at = Some(now);
        self.started = Some(now);
        self.lost = false;
        self.reset_quiet();
    }

    fn reset_quiet(&mut self) {
        self.quiet_since = None;
        self.stable_frames = 0;
        self.anchor.clear();
    }

    fn sample(frame: &AutoFrame) -> Vec<[u8; 3]> {
        let (bytes, width, height, stride, red, blue) = match frame {
            AutoFrame::Ready(frame) => (
                frame.rgba.as_slice(),
                frame.width,
                frame.height,
                frame.width as usize * 4,
                0,
                2,
            ),
            AutoFrame::Bgra {
                data,
                width,
                height,
                stride,
            } => (data.bytes(), *width, *height, *stride, 2, 0),
        };
        let (width, height) = (width as usize, height as usize);
        let mut sample = Vec::with_capacity(Self::COLUMNS * Self::ROWS);
        for row in 0..Self::ROWS {
            let y = (2 * row + 1) * height / (2 * Self::ROWS);
            let line = &bytes[y * stride..][..width * 4];
            for col in 0..Self::COLUMNS {
                let x = (2 * col + 1) * width / (2 * Self::COLUMNS);
                let i = x * 4;
                sample.push([line[i + red], line[i + 1], line[i + blue]]);
            }
        }
        sample
    }

    fn stable(&mut self, sample: Vec<[u8; 3]>, now: Instant) -> bool {
        let changed = self
            .anchor
            .iter()
            .zip(&sample)
            .filter(|(a, b)| a.iter().zip(b.iter()).any(|(a, b)| a.abs_diff(*b) > 6))
            .count();
        if self.anchor.is_empty() || changed * 100 > sample.len() {
            self.anchor = sample;
            self.quiet_since = Some(now);
            self.stable_frames = 1;
            return false;
        }
        self.stable_frames = self.stable_frames.saturating_add(1);
        let quiet = now.saturating_duration_since(self.quiet_since.unwrap_or(now));
        if self.stable_frames < 3 || quiet < Self::QUIET {
            return false;
        }
        if self.posted_at.is_some() && quiet < Self::DRAW {
            let rows = (Self::ROWS as f64 * f64::from(self.points()) / self.height).ceil() as usize;
            let mut blank = 0;
            let mut color = [0; 3];
            for row in sample.rchunks_exact(Self::COLUMNS).take(rows * 2) {
                let body = &row[Self::COLUMNS / 4..3 * Self::COLUMNS / 4];
                if body[0] != color {
                    color = body[0];
                    blank = 0;
                }
                if body.iter().all(|pixel| *pixel == color) {
                    blank += 1;
                    if blank * 2 >= rows {
                        return false;
                    }
                } else {
                    blank = 0;
                }
            }
        }
        true
    }

    fn see(&mut self, frame: AutoFrame, now: Instant, stitcher: &mut AnyDirection) -> AutoAction {
        self.step = None;
        let elapsed = now.saturating_duration_since(*self.started.get_or_insert(now));
        if elapsed >= Self::LIMIT {
            return AutoAction::End(AutoEnd::Lost);
        }
        if !self.stable(Self::sample(&frame), now) {
            return AutoAction::Wait;
        }
        let Some(frame) = frame.into_frame() else {
            return AutoAction::End(AutoEnd::GrabFailed);
        };
        let points = self.points();
        let expected = f64::from(points) * f64::from(frame.height) / self.height;
        let max_shift = (expected * 1.5).ceil() as i32 + 2;
        let step = stitcher.push_verified(frame, max_shift);
        self.step = Some(step);
        match step {
            Step::Started => AutoAction::Post(points),
            Step::Moved { .. } => {
                self.moved = true;
                AutoAction::Post(points)
            }
            Step::Full => AutoAction::End(AutoEnd::Full),
            Step::Lost => {
                self.lost = true;
                self.reset_quiet();
                AutoAction::Wait
            }
            Step::Still if elapsed < Self::RESPONSE || self.lost => AutoAction::Wait,
            Step::Still if self.moved => AutoAction::End(AutoEnd::Bottom),
            Step::Still => AutoAction::End(AutoEnd::NoMovement),
        }
    }
}

#[cfg(target_os = "macos")]
fn run_auto_capture(
    region: Region,
    shared: Arc<Shared>,
    grabber: Grabber,
    preview_pixels: (u32, u32),
    first: Option<Frame>,
    anchor: ((f64, f64), Option<u32>),
) -> AnyDirection {
    let (scroll_at, expected) = anchor;
    let mut window = mac::ScrollTarget::at(scroll_at, expected);
    let mut waiting_for_target = None;
    let mut stitcher = AnyDirection::vertical(MAX_BYTES);
    let mut auto = AutoCapture::new(region.local.height);
    let start = Instant::now();
    let mut timings = Timings {
        started: Some(start),
        ..Timings::default()
    };
    let mut failed_since = None;
    let mut last_grab = None::<Instant>;
    let mut first = first;
    let stopped = || shared.stop.load(Ordering::Acquire);
    wait_for_backdrop(&shared);
    let end = loop {
        if stopped() {
            break None;
        }
        if !shared.backdrop_shown.load(Ordering::Acquire) || HANDING_OFF.load(Ordering::Acquire) {
            if start.elapsed() >= AutoCapture::LIMIT {
                break Some(AutoEnd::GrabFailed);
            }
            std::thread::sleep(FRAME_INTERVAL);
            continue;
        }
        if let Some(last) = last_grab
            && let Some(rest) = FRAME_INTERVAL.checked_sub(last.elapsed())
        {
            std::thread::sleep(rest);
        }
        if stopped() {
            break None;
        }
        let tick = Instant::now();
        last_grab = Some(tick);
        let below = shared.below_window.load(Ordering::Acquire);
        let panels = shared.panels.lock().map(|p| p.clone()).unwrap_or_default();
        let Some(frame) = grabber.grab_auto(&region, below, &panels) else {
            auto.reset_quiet();
            if failed_since.get_or_insert(tick).elapsed() >= Duration::from_secs(1) {
                break Some(AutoEnd::GrabFailed);
            }
            continue;
        };
        if stopped() {
            break None;
        }
        let current = mac::ScrollTarget::at(scroll_at, expected);
        if timings.frames == 0
            && let Some(candidate) = current
            && candidate.matches_start(window, expected)
        {
            window = current;
        }
        if window.is_none() || current != window {
            if timings.frames == 0
                && (window.is_some() || expected.is_some())
                && waiting_for_target.get_or_insert(tick).elapsed() < FIRST_GRAB_WAIT
            {
                continue;
            }
            tracing::warn!(
                started = timings.frames != 0,
                picked = expected.is_some(),
                bound = window.is_some(),
                visible = current.is_some(),
                "scrolling capture could not verify the target window"
            );
            break Some(AutoEnd::PostFailed);
        }
        failed_since = None;
        let now = Instant::now();
        let action = auto.see(frame, now, &mut stitcher);
        let grab_ms = now.saturating_duration_since(tick).as_secs_f32() * 1000.;
        let stitch_ms = now.elapsed().as_secs_f32() * 1000.;
        timings.grab_ms.push(grab_ms);
        timings.stitch_ms.push(stitch_ms);
        timings.frames += 1;
        match auto.step {
            Some(Step::Moved { .. }) => timings.moved += 1,
            Some(Step::Still) => timings.still += 1,
            Some(Step::Lost) => timings.lost += 1,
            _ => {}
        }
        let repaired = stitcher.take_repaired();
        if matches!(action, AutoAction::Post(_)) || repaired {
            first = None;
            let preview = stitcher.preview(preview_pixels.0, preview_pixels.1);
            let lines = stitcher.length();
            if let Ok(mut report) = shared.report.lock() {
                if let Some(preview) = preview {
                    report.preview = Some(preview);
                    report.preview_generation += 1;
                }
                report.lines = lines;
                report.moved = auto.moved;
                let _ = shared.wake.try_send(());
            }
        }
        match action {
            AutoAction::Wait => {}
            AutoAction::End(end) => break Some(end),
            AutoAction::Post(points) => {
                if stopped() {
                    break None;
                }
                if !window.is_some_and(|window| window.post(scroll_at, points, &shared.stop)) {
                    break Some(AutoEnd::PostFailed);
                }
                auto.posted(Instant::now());
            }
        }
    };
    if (end.is_none() || stitcher.length() == 0)
        && let Some(first) = first
    {
        stitcher.push_verified(first, 0);
    }
    let lines = stitcher.length();
    if let Some(end) = end
        && let Ok(mut report) = shared.report.lock()
    {
        report.lines = lines;
        report.full = end == AutoEnd::Full;
        report.grab_failed = end == AutoEnd::GrabFailed;
        report.end = Some(end);
        let _ = shared.wake.try_send(());
    }
    let summary = timings.summary();
    tracing::info!(
        lines,
        ?end,
        identical = stitcher.identical_frames(),
        "automatic scrolling capture stopped: {summary}"
    );
    stitcher
}

fn run_capture(
    region: Region,
    target: ScreenCaptureTarget,
    shared: Arc<Shared>,
    grabber: Grabber,
    preview_pixels: (u32, u32),
    mut first: Option<Frame>,
) -> AnyDirection {
    // `CAP_GPUI_SCROLL_MAX_BYTES`: a smaller size limit, for testing the full
    // capture without minutes of scrolling.
    let max_bytes = if cfg!(debug_assertions) {
        std::env::var("CAP_GPUI_SCROLL_MAX_BYTES")
            .ok()
            .and_then(|bytes| bytes.parse().ok())
            .unwrap_or(MAX_BYTES)
            .min(MAX_BYTES)
    } else {
        MAX_BYTES
    };
    let mut stitcher = AnyDirection::new(max_bytes);
    // `CAP_GPUI_SCROLL_TRACE=<file>`: every frame's step, and for a lost frame
    // the numbers the match decided on.
    let mut trace = cfg!(debug_assertions)
        .then(|| std::env::var_os("CAP_GPUI_SCROLL_TRACE"))
        .flatten()
        .and_then(|path| std::fs::File::create(path).ok())
        .map(std::io::BufWriter::new);
    if trace.is_some() {
        stitcher.trace();
    }
    let mut timings = Timings::default();
    let mut auto = AutoScroll::default();
    let mut last_preview: Option<Instant> = None;
    let mut preview_dirty = false;
    let global = region.global();
    let scroll_step = (region.local.height * 0.3).clamp(40., 300.) as i32;

    let mut failed_grabs = 0u32;
    let mut previous_grab: Option<Instant> = None;
    timings.started = Some(Instant::now());
    let frames = std::iter::from_fn(|| {
        if let Some(first) = first.take() {
            return Some((Some(first), Duration::ZERO));
        }
        if shared.stop.load(Ordering::Acquire) {
            return None;
        }
        if let Some(previous) = previous_grab {
            if let Some(rest) = FRAME_INTERVAL.checked_sub(previous.elapsed()) {
                std::thread::sleep(rest);
            }
        } else {
            wait_for_backdrop(&shared);
        }
        if shared.stop.load(Ordering::Acquire) {
            return None;
        }
        let tick = Instant::now();
        previous_grab = Some(tick);
        let below = shared.below_window.load(Ordering::Acquire);
        let panels = shared
            .panels
            .lock()
            .map(|panels| panels.clone())
            .unwrap_or_default();
        let frame = grabber.grab(&region, &target, below, &panels);
        Some((frame, tick.elapsed()))
    });
    let process = |(frame, grabbed): (Option<Frame>, Duration)| {
        let Some(frame) = frame else {
            failed_grabs = failed_grabs.saturating_add(1);
            if failed_grabs == FAILED_GRABS_SHOWN {
                tracing::warn!("scrolling capture cannot grab the region");
                if let Ok(mut report) = shared.report.lock() {
                    report.grab_failed = true;
                }
            }
            return;
        };
        failed_grabs = 0;
        let tick = Instant::now();
        let step = stitcher.push(frame);
        let stitched = tick.elapsed();
        if let Some(trace) = trace.as_mut() {
            use std::io::Write as _;
            let at = timings
                .started
                .map_or(0, |started| started.elapsed().as_millis());
            let why = stitcher.take_trace().unwrap_or_default();
            let ms = stitched.as_secs_f32() * 1000.;
            let grab = grabbed.as_secs_f32() * 1000.;
            let _ = writeln!(
                trace,
                "{at} {step:?} {why} grab_ms={grab:.2} stitch_ms={ms:.2}"
            );
        }
        timings.frames += 1;
        match step {
            Step::Moved { .. } => timings.moved += 1,
            Step::Still => timings.still += 1,
            Step::Lost => timings.lost += 1,
            Step::Started | Step::Full => {}
        }
        timings.grab_ms.push(grabbed.as_secs_f32() * 1000.);
        timings.stitch_ms.push(stitched.as_secs_f32() * 1000.);

        let mut cursor_outside = false;
        let mut auto_ended = false;
        if shared.auto.load(Ordering::Acquire) {
            cursor_outside = pointer_outside(&region);
            let now = Instant::now();
            auto.see(step, stitcher.repainted(), stitcher.drew_blank(), now);
            if auto.ended(now) || stitcher.is_full() {
                shared.auto.store(false, Ordering::Release);
                auto = AutoScroll::default();
                auto_ended = true;
            } else if auto.may_post() && !cursor_outside {
                let center = (global.x + global.width / 2., global.y + global.height / 2.);
                if post_scroll(center, scroll_step) {
                    auto.posted(now);
                }
            }
        }

        preview_dirty |= matches!(step, Step::Started | Step::Moved { .. } | Step::Full)
            || stitcher.take_repaired();
        let due = last_preview.is_none_or(|last| last.elapsed() >= PREVIEW_INTERVAL);
        let preview = (preview_dirty && due)
            .then(|| stitcher.preview(preview_pixels.0, preview_pixels.1))
            .flatten();
        if preview.is_some() {
            preview_dirty = false;
            last_preview = Some(Instant::now());
        }
        if let Ok(mut report) = shared.report.lock() {
            if let Some(preview) = preview {
                report.preview = Some(preview);
                report.preview_generation += 1;
                let _ = shared.wake.try_send(());
            }
            report.lines = stitcher.length();
            report.moved |= matches!(step, Step::Moved { .. });
            let now = Instant::now();
            report.lost_prompt.see(step, stitcher.too_fast(), now);
            report.full = stitcher.is_full();
            report.cursor_outside = cursor_outside;
            report.auto_ended |= auto_ended;
            report.grab_failed = false;
            if report.lost_prompt.shown && report.moved && step == Step::Lost {
                report.pointer =
                    cursor_position().map(|(x, y)| (x / region.scale, y / region.scale));
            }
        }
    };
    #[cfg(target_os = "macos")]
    process_while_grabbing(frames, process);
    #[cfg(not(target_os = "macos"))]
    frames.for_each(process);
    let summary = timings.summary();
    tracing::info!(
        lines = stitcher.length(),
        axis = ?stitcher.axis(),
        "scrolling capture stopped: {summary}"
    );
    if cfg!(debug_assertions)
        && let Ok(path) = std::env::var("CAP_GPUI_SCROLL_STATS")
    {
        let written = std::fs::write(path, format!("{summary} lines={}\n", stitcher.length()));
        if let Err(error) = written {
            tracing::warn!("could not write the scrolling capture stats: {error}");
        }
    }
    stitcher
}

struct Grabber {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    runtime: tokio::runtime::Handle,
}

impl Grabber {
    fn new(cx: &App) -> Self {
        let _ = cx;
        Self {
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            runtime: gpui_tokio::Tokio::handle(cx),
        }
    }

    #[cfg(target_os = "macos")]
    fn grab(
        &self,
        region: &Region,
        _target: &ScreenCaptureTarget,
        below: u32,
        panels: &[u32],
    ) -> Option<Frame> {
        self.grab_auto(region, below, panels)?.into_frame()
    }

    #[cfg(target_os = "macos")]
    fn grab_auto(&self, region: &Region, below: u32, panels: &[u32]) -> Option<AutoFrame> {
        if below != 0 {
            let mut excluded = panels.to_vec();
            excluded.extend(crate::overlay_backdrop::controls_window());
            return mac::grab_below(region.global(), below, &excluded);
        }
        let local = region.local;
        if let Some(image) = crate::overlay_backdrop::grab_without_controls(
            &region.display,
            Some((local.x, local.y, local.width, local.height)),
        ) {
            let (width, height) = image.dimensions();
            let mut bytes = image.into_raw();
            cap_gpui_kernels::frame::swap_red_blue(&mut bytes);
            return Frame::new(width, height, bytes).map(AutoFrame::Ready);
        }
        mac::grab(&region.display, region.local)
    }

    /// The shared screenshot path, one capture per frame: slower than
    /// macOS's, so fast scrolling asks to slow down sooner. On X11 the
    /// backdrop leaves the region open, so the grab sees the app beneath.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn grab(
        &self,
        _region: &Region,
        target: &ScreenCaptureTarget,
        _below: u32,
        _panels: &[u32],
    ) -> Option<Frame> {
        // Wayland: each frame is a portal request, which must not hold the
        // session up if the desktop never answers it.
        #[cfg(target_os = "linux")]
        if cap_recording::screenshot::uses_wayland_portal() {
            let started = Instant::now();
            let image = self
                .runtime
                .block_on(async {
                    tokio::time::timeout(
                        WAYLAND_GRAB_TIMEOUT,
                        cap_recording::screenshot::capture_screenshot(target.clone()),
                    )
                    .await
                })
                .map_err(|_| anyhow::anyhow!("no answer in {:?}", WAYLAND_GRAB_TIMEOUT))
                .and_then(|grabbed| grabbed)
                .inspect_err(|error| tracing::info!("scrolling capture grab failed: {error:#}"))
                .ok()?
                .to_rgba8();
            tracing::debug!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                "scrolling capture grabbed a frame"
            );
            let (width, height) = image.dimensions();
            return Frame::new(width, height, image.into_raw());
        }
        let image = self
            .runtime
            .block_on(crate::screenshot::capture_screen(target.clone()))
            .inspect_err(|error| tracing::debug!("scrolling capture grab failed: {error:#}"))
            .ok()?
            .to_rgba8();
        let (width, height) = image.dimensions();
        Frame::new(width, height, image.into_raw())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    fn grab(
        &self,
        _region: &Region,
        _target: &ScreenCaptureTarget,
        _below: u32,
        _panels: &[u32],
    ) -> Option<Frame> {
        None
    }
}

fn cursor_position() -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    {
        mac::cursor_position()
    }
    #[cfg(target_os = "linux")]
    {
        crate::x11_query::pointer()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// On Windows the wheel turns under the pointer, so Auto-Scroll also waits
/// while the pointer is over Cap's own bar.
fn pointer_outside(region: &Region) -> bool {
    #[cfg(target_os = "windows")]
    {
        !win::pointer_inside(&region.display, region.local) || win::pointer_over_cap()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let global = region.global();
        cursor_position()
            .map(|(x, y)| (x / region.scale, y / region.scale))
            .is_some_and(|(x, y)| !global.contains(x, y))
    }
}

fn post_scroll(at: (f64, f64), points: i32) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::post_scroll(at, points)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = at;
        win::post_scroll(points)
    }
    #[cfg(target_os = "linux")]
    {
        // XTest wheel clicks land where the pointer is, which the loop has
        // checked is inside the region.
        let _ = at;
        x11::post_scroll(points)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (at, points);
        false
    }
}

/// The reference's alert: Open System Settings registers Cap for posting
/// events and opens the Accessibility pane; Cancel does nothing.
fn ask_for_scroll_events() {
    #[cfg(target_os = "macos")]
    if platform::ask_above_panels(
        tr::scrolling_capture::needs_permission(),
        tr::main::device::access::open_system_settings(),
        tr::common::cancel(),
    ) {
        mac::request_post_events();
        crate::permissions::open_permission_settings(
            crate::permissions::OSPermission::Accessibility,
        );
    }
}

fn scroll_events_allowed() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::post_events_allowed()
    }
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        x11::post_events_allowed()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

#[cfg(target_os = "windows")]
mod win;

/// Wheel events through XTest. One wheel click scrolls a few lines, which
/// apps size differently; a post of `points` sends about one click per
/// 60 points, at least one.
#[cfg(target_os = "linux")]
mod x11 {
    use x11rb::connection::{Connection as _, RequestConnection as _};
    use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::wrapper::ConnectionExt as _;

    const POINTS_PER_CLICK: i32 = 60;
    const MAX_CLICKS: i32 = 6;

    /// Wheel clicks for a scroll of `points`, and the button: 5 scrolls the
    /// content up (the wheel turned towards the user), 4 down.
    pub(super) fn clicks_for(points: i32) -> (u8, i32) {
        let button = if points >= 0 { 5 } else { 4 };
        let clicks = (points.abs() + POINTS_PER_CLICK / 2) / POINTS_PER_CLICK;
        (button, clicks.clamp(1, MAX_CLICKS))
    }

    pub(super) fn post_scroll(points: i32) -> bool {
        let (button, clicks) = clicks_for(points);
        let posted = || -> anyhow::Result<()> {
            let (connection, screen) = x11rb::connect(None)?;
            let root = connection
                .setup()
                .roots
                .get(screen)
                .ok_or_else(|| anyhow::anyhow!("no X11 screen"))?
                .root;
            for _ in 0..clicks {
                for kind in [BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT] {
                    connection.xtest_fake_input(kind, button, 0, root, 0, 0, 0)?;
                }
            }
            connection.flush()?;
            connection.sync()?;
            Ok(())
        };
        posted()
            .inspect_err(
                |error| tracing::debug!(%error, "scrolling capture could not post a scroll"),
            )
            .is_ok()
    }

    /// The X server has the XTest extension: every common one does.
    pub(super) fn post_events_allowed() -> bool {
        x11rb::connect(None)
            .ok()
            .and_then(|(connection, _)| {
                connection
                    .extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME)
                    .ok()
                    .flatten()
            })
            .is_some()
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use core_foundation::array::{
        CFArrayCreate, CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef,
    };
    use core_foundation::base::{CFIndex, TCFType};
    use core_foundation::data::{CFData, CFDataRef};
    use scap_targets::DisplayId;

    use super::{AutoFrame, Rect};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    type CGImageRef = *const c_void;

    const SCROLL_UNIT_PIXEL: u32 = 0;
    const LIST_ON_SCREEN_BELOW_WINDOW: u32 = 1 << 2;
    const IMAGE_BEST_RESOLUTION: u32 = 1 << 3;
    const HID_EVENT_TAP: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateImageForRect(display: u32, rect: CGRect) -> CGImageRef;
        fn CGWindowListCreateImage(
            rect: CGRect,
            list_option: u32,
            window: u32,
            image_option: u32,
        ) -> CGImageRef;
        fn CGWindowListCreate(list_option: u32, window: u32) -> CFArrayRef;
        fn CGWindowListCreateImageFromArray(
            rect: CGRect,
            windows: CFArrayRef,
            image_option: u32,
        ) -> CGImageRef;
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageGetBytesPerRow(image: CGImageRef) -> usize;
        fn CGImageGetBitsPerPixel(image: CGImageRef) -> usize;
        fn CGImageGetDataProvider(image: CGImageRef) -> *const c_void;
        fn CGDataProviderCopyData(provider: *const c_void) -> CFDataRef;
        fn CGImageRelease(image: CGImageRef);
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
        fn CGEventCreateScrollWheelEvent2(
            source: *const c_void,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> *mut c_void;
        fn CGEventSetLocation(event: *mut c_void, location: CGPoint);
        fn CGEventSetFlags(event: *mut c_void, flags: u64);
        fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
        fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
        fn CGEventPostToPid(pid: i32, event: *mut c_void);
        fn CGEventPost(tap: u32, event: *mut c_void);
        fn CGPreflightPostEventAccess() -> bool;
        fn CGRequestPostEventAccess() -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    /// `CGDisplayCreateImageForRect` leaves the cursor out, and costs a few
    /// milliseconds for a Retina-sized region.
    pub(super) fn grab(display: &DisplayId, local: Rect) -> Option<AutoFrame> {
        let display = scap_targets::Display::from_id(display)?;
        let display_id = display.raw_handle().inner().id;
        let rect = CGRect {
            origin: CGPoint {
                x: local.x,
                y: local.y,
            },
            size: CGSize {
                width: local.width,
                height: local.height,
            },
        };
        unsafe {
            let image = CGDisplayCreateImageForRect(display_id, rect);
            if image.is_null() {
                return None;
            }
            let frame = copy_bgra(image);
            CGImageRelease(image);
            frame
        }
    }

    /// Everything on screen beneath `window` inside `global` but `panels`,
    /// so Cap's own panels over the region are not in the frame.
    pub(super) fn grab_below(global: Rect, window: u32, panels: &[u32]) -> Option<AutoFrame> {
        let rect = CGRect {
            origin: CGPoint {
                x: global.x,
                y: global.y,
            },
            size: CGSize {
                width: global.width,
                height: global.height,
            },
        };
        unsafe {
            let image = if panels.is_empty() {
                CGWindowListCreateImage(
                    rect,
                    LIST_ON_SCREEN_BELOW_WINDOW,
                    window,
                    IMAGE_BEST_RESOLUTION,
                )
            } else {
                let below = CGWindowListCreate(LIST_ON_SCREEN_BELOW_WINDOW, window);
                if below.is_null() {
                    return None;
                }
                // The array holds window numbers, not objects.
                let kept: Vec<*const c_void> = (0..CFArrayGetCount(below))
                    .map(|index| CFArrayGetValueAtIndex(below, index))
                    .filter(|number| !panels.contains(&(*number as usize as u32)))
                    .collect();
                CFRelease(below.cast());
                let list = CFArrayCreate(
                    std::ptr::null(),
                    kept.as_ptr(),
                    kept.len() as CFIndex,
                    std::ptr::null(),
                );
                if list.is_null() {
                    return None;
                }
                let image = CGWindowListCreateImageFromArray(rect, list, IMAGE_BEST_RESOLUTION);
                CFRelease(list.cast());
                image
            };
            if image.is_null() {
                return None;
            }
            let frame = copy_bgra(image);
            CGImageRelease(image);
            frame
        }
    }

    unsafe fn copy_bgra(image: CGImageRef) -> Option<AutoFrame> {
        let (width, height, stride, bits) = unsafe {
            (
                CGImageGetWidth(image),
                CGImageGetHeight(image),
                CGImageGetBytesPerRow(image),
                CGImageGetBitsPerPixel(image),
            )
        };
        if bits != 32 || width == 0 || height == 0 || stride < width.checked_mul(4)? {
            return None;
        }
        let size = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        let provider = unsafe { CGImageGetDataProvider(image) };
        if provider.is_null() {
            return None;
        }
        let data = unsafe { CGDataProviderCopyData(provider) };
        if data.is_null() {
            return None;
        }
        let data = unsafe { CFData::wrap_under_create_rule(data) };
        AutoFrame::bgra(data, size.0, size.1, stride)
    }

    pub(super) fn cursor_position() -> Option<(f64, f64)> {
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let location = CGEventGetLocation(event);
            CFRelease(event);
            Some((location.x, location.y))
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(super) struct ScrollTarget {
        pid: i32,
        number: u32,
        bounds: Rect,
    }

    impl ScrollTarget {
        pub(super) fn matches_start(self, before: Option<Self>, picked: Option<u32>) -> bool {
            match before {
                Some(old) => old.pid == self.pid && old.number == self.number,
                None => picked == Some(self.number),
            }
        }

        fn selectable_layer(layer: i32, number: u32, picked: Option<u32>) -> bool {
            layer == 0 || ((1..=5).contains(&layer) && picked == Some(number))
        }

        pub(super) fn at(at: (f64, f64), expected: Option<u32>) -> Option<Self> {
            use core_foundation::array::CFArray;
            use core_foundation::base::CFType;
            use core_foundation::dictionary::CFDictionary;
            use core_foundation::number::CFNumber;
            use core_foundation::string::{CFString, CFStringRef};

            #[link(name = "CoreGraphics", kind = "framework")]
            unsafe extern "C" {
                fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
                static kCGWindowOwnerPID: CFStringRef;
                static kCGWindowNumber: CFStringRef;
                static kCGWindowLayer: CFStringRef;
                static kCGWindowBounds: CFStringRef;
            }
            let list = unsafe {
                let raw = CGWindowListCopyWindowInfo(1 | (1 << 4), 0);
                if raw.is_null() {
                    return None;
                }
                CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(raw)
            };
            let (owner, id, layer, frame) = unsafe {
                (
                    CFString::wrap_under_get_rule(kCGWindowOwnerPID),
                    CFString::wrap_under_get_rule(kCGWindowNumber),
                    CFString::wrap_under_get_rule(kCGWindowLayer),
                    CFString::wrap_under_get_rule(kCGWindowBounds),
                )
            };
            let number = |dict: &CFDictionary<CFString, CFType>, key: &CFString| {
                dict.find(key)?.downcast::<CFNumber>()?.to_f64()
            };
            for entry in list.iter() {
                let pid = number(&entry, &owner)? as i32;
                if pid == std::process::id() as i32 {
                    continue;
                }
                let level = number(&entry, &layer)? as i32;
                let window = number(&entry, &id)? as u32;
                if !Self::selectable_layer(level, window, expected) {
                    continue;
                }
                let raw = entry.find(&frame)?.downcast::<CFDictionary>()?;
                let fields: CFDictionary<CFString, CFType> =
                    unsafe { CFDictionary::wrap_under_get_rule(raw.as_concrete_TypeRef()) };
                let field = |key| number(&fields, &CFString::from_static_string(key));
                let bounds = Rect {
                    x: field("X")?,
                    y: field("Y")?,
                    width: field("Width")?,
                    height: field("Height")?,
                };
                if bounds.contains(at.0, at.1) {
                    return (pid > 0 && window != 0 && expected.is_none_or(|n| n == window))
                        .then_some(Self {
                            pid,
                            number: window,
                            bounds,
                        });
                }
            }
            None
        }

        fn wheel_event(self, at: (f64, f64), points: i32) -> Option<core_foundation::base::CFType> {
            if points <= 0 || !self.bounds.contains(at.0, at.1) {
                return None;
            }
            unsafe {
                type SetWindowLocation = unsafe extern "C" fn(*mut c_void, CGPoint);
                let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"CGEventSetWindowLocation".as_ptr());
                if symbol.is_null() {
                    return None;
                }
                let set_window_location =
                    std::mem::transmute::<*mut c_void, SetWindowLocation>(symbol);
                let event = CGEventCreateScrollWheelEvent2(
                    std::ptr::null(),
                    SCROLL_UNIT_PIXEL,
                    1,
                    -points,
                    0,
                    0,
                );
                if event.is_null() {
                    return None;
                }
                CGEventSetLocation(event, CGPoint { x: at.0, y: at.1 });
                CGEventSetFlags(event, 0);
                set_window_location(
                    event,
                    CGPoint {
                        x: at.0 - self.bounds.x,
                        y: at.1 - self.bounds.y,
                    },
                );
                const TARGET_PID: u32 = 40;
                // Process posts skip WindowServer routing. AppKit otherwise receives
                // windowNumber 0 or a window-local point of (-1, -1).
                const EVENT_WINDOW: u32 = 51;
                const WINDOW_UNDER_POINTER: u32 = 91;
                const WINDOW_HANDLING_EVENT: u32 = 92;
                CGEventSetIntegerValueField(event, TARGET_PID, i64::from(self.pid));
                for field in [EVENT_WINDOW, WINDOW_UNDER_POINTER, WINDOW_HANDLING_EVENT] {
                    CGEventSetIntegerValueField(event, field, i64::from(self.number));
                }
                let owned = core_foundation::base::CFType::wrap_under_create_rule(event);
                (CGEventGetIntegerValueField(event, EVENT_WINDOW) == i64::from(self.number))
                    .then_some(owned)
            }
        }

        pub(super) fn post(
            self,
            at: (f64, f64),
            points: i32,
            stop: &std::sync::atomic::AtomicBool,
        ) -> bool {
            let Some(event) = self.wheel_event(at, points) else {
                return false;
            };
            if !post_events_allowed()
                || Self::at(at, Some(self.number)) != Some(self)
                || stop.load(std::sync::atomic::Ordering::Acquire)
            {
                return false;
            }
            unsafe { CGEventPostToPid(self.pid, event.as_CFTypeRef().cast_mut()) };
            true
        }
    }

    pub(super) fn post_scroll(at: (f64, f64), points: i32) -> bool {
        unsafe {
            let event = CGEventCreateScrollWheelEvent2(
                std::ptr::null(),
                SCROLL_UNIT_PIXEL,
                1,
                -points,
                0,
                0,
            );
            if event.is_null() {
                return false;
            }
            CGEventSetLocation(event, CGPoint { x: at.0, y: at.1 });
            CGEventPost(HID_EVENT_TAP, event);
            CFRelease(event);
        }
        true
    }

    /// Checks only: asking would raise the system's own prompt, where Cap
    /// shows its alert first.
    pub(super) fn post_events_allowed() -> bool {
        unsafe { CGPreflightPostEventAccess() }
    }

    /// Lists Cap under Accessibility so the pane it opens has a switch.
    pub(super) fn request_post_events() {
        unsafe {
            CGRequestPostEventAccess();
        }
    }

    #[test]
    fn the_picker_handoff_keeps_the_same_window_and_process() {
        let original = ScrollTarget {
            pid: 11,
            number: 42,
            bounds: Rect {
                x: 100.,
                y: 40.,
                width: 900.,
                height: 600.,
            },
        };
        let mut current = original;
        current.bounds.y += 1.;
        assert_ne!(original, current);
        assert!(current.matches_start(Some(original), None));
        assert!(current.matches_start(None, Some(42)));
        assert!(!current.matches_start(None, None));
        assert!(!current.matches_start(None, Some(43)));
        current.pid += 1;
        assert!(!current.matches_start(Some(original), Some(42)));
        current.pid = original.pid;
        current.number += 1;
        assert!(!current.matches_start(Some(original), None));
    }

    #[test]
    fn only_an_explicitly_picked_window_can_be_above_the_normal_layer() {
        assert!(ScrollTarget::selectable_layer(0, 42, None));
        assert!(ScrollTarget::selectable_layer(5, 42, Some(42)));
        assert!(!ScrollTarget::selectable_layer(1, 42, None));
        assert!(!ScrollTarget::selectable_layer(1, 42, Some(41)));
        assert!(!ScrollTarget::selectable_layer(6, 42, Some(42)));
        assert!(!ScrollTarget::selectable_layer(-1, 42, Some(42)));
    }

    #[test]
    fn a_directed_wheel_has_a_window_and_a_point_inside_it_before_posting() {
        let target = ScrollTarget {
            pid: 32456,
            number: 54321,
            bounds: Rect {
                x: -1210.,
                y: 140.,
                width: 1250.,
                height: 840.,
            },
        };
        let at = (-535., 640.);
        assert!(target.wheel_event(at, 0).is_none());
        assert!(target.wheel_event((40., 640.), 85).is_none());
        let event = target.wheel_event(at, 85).unwrap();
        unsafe {
            let raw = event.as_CFTypeRef();
            let cg = &*raw.cast::<objc2_core_graphics::CGEvent>();
            let ns = objc2_app_kit::NSEvent::eventWithCGEvent(cg).unwrap();
            assert_eq!(ns.windowNumber(), target.number as isize);
            assert!(ns.hasPreciseScrollingDeltas());
            assert_eq!(ns.scrollingDeltaY(), -85.);
            let global = CGEventGetLocation(raw.cast_mut());
            assert_eq!((global.x, global.y), at);
            type GetWindowLocation = unsafe extern "C" fn(*const c_void) -> CGPoint;
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"CGEventGetWindowLocation".as_ptr());
            assert!(!symbol.is_null());
            let get = std::mem::transmute::<*mut c_void, GetWindowLocation>(symbol);
            let local = get(raw);
            assert_eq!((local.x, local.y), (675., 500.));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Capturing,
    Finishing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    GrabFailed,
    Full,
    SlowDown,
    NoOverlap,
    ScrollBack,
    VeryLarge,
    MoveCursorHere,
    Quiet,
}

impl Status {
    fn text(self) -> Option<&'static str> {
        Some(match self {
            Self::GrabFailed => tr::scrolling_capture::grab_failed(),
            Self::Full => tr::scrolling_capture::full(),
            Self::SlowDown => tr::scrolling_capture::slow_down(),
            Self::NoOverlap => tr::scrolling_capture::no_overlap(),
            Self::ScrollBack => tr::scrolling_capture::scroll_back(),
            Self::VeryLarge => tr::scrolling_capture::very_large(),
            Self::MoveCursorHere => tr::scrolling_capture::move_cursor_here(),
            Self::Quiet => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Snapshot {
    lines: usize,
    moved: bool,
    slow_down: bool,
    lost: bool,
    full: bool,
    cursor_outside: bool,
    grab_failed: bool,
}

fn status(phase: Phase, snapshot: Snapshot, auto: bool) -> Status {
    if phase == Phase::Ready {
        Status::Quiet
    } else if snapshot.grab_failed {
        Status::GrabFailed
    } else if snapshot.full {
        Status::Full
    } else if snapshot.lost && !snapshot.moved {
        Status::NoOverlap
    } else if snapshot.slow_down {
        Status::SlowDown
    } else if snapshot.lost {
        Status::ScrollBack
    } else if snapshot.lines >= LARGE_LINES {
        Status::VeryLarge
    } else if auto && snapshot.cursor_outside {
        Status::MoveCursorHere
    } else {
        Status::Quiet
    }
}

fn offers_auto_scroll(phase: Phase, auto: bool, auto_used: bool, moved: bool) -> bool {
    !AUTO_ONLY && auto_scroll_supported() && phase != Phase::Ready && (auto || auto_used || !moved)
}

pub struct ScrollSession {
    region: Region,
    target: ScreenCaptureTarget,
    shared: Arc<Shared>,
    grabber: Option<Grabber>,
    worker: Option<std::thread::JoinHandle<AnyDirection>>,
    preview_pixels: (u32, u32),
    /// Grabbed beneath the picker at Start, before Cap's own panels exist.
    first: Option<Frame>,
    phase: Phase,
    snapshot: Snapshot,
    auto: bool,
    auto_used: bool,
    end: Option<AutoEnd>,
    preview: Option<Arc<RenderImage>>,
    preview_generation: u64,
    preview_box: Option<(Rect, Side)>,
    status_top: Option<f64>,
    pointer: Option<(f64, f64)>,
    panels_in_region: bool,
    counter_below: bool,
    finish_on_return: Option<Task<()>>,
    /// This session holds the recording bar off screen
    /// (`controls_window::hold_for_scrolling`) and lets go of it once.
    holds_bar: bool,
    _tick: Task<()>,
}

impl ScrollSession {
    fn status(&self) -> Status {
        status(self.phase, self.snapshot, self.auto)
    }

    fn start_capture(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Ready {
            return;
        }
        #[cfg(target_os = "macos")]
        if !scroll_events_allowed() {
            cx.defer(|cx| {
                cancel(cx);
                cx.spawn(async move |_| ask_for_scroll_events()).detach();
            });
            return;
        }
        let Some(grabber) = self.grabber.take() else {
            return;
        };
        let (region, target, shared, preview_pixels, first) = (
            self.region.clone(),
            self.target.clone(),
            self.shared.clone(),
            self.preview_pixels,
            self.first.take(),
        );
        #[cfg(target_os = "macos")]
        let anchor = scroll_anchor(
            &region,
            SCROLL_PICK.lock().ok().and_then(|mut pick| pick.take()),
        );
        let worker = std::thread::Builder::new()
            .name("scrolling-capture".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                if AUTO_ONLY {
                    return run_auto_capture(
                        region,
                        shared,
                        grabber,
                        preview_pixels,
                        first,
                        anchor,
                    );
                }
                run_capture(region, target, shared, grabber, preview_pixels, first)
            });
        match worker {
            Ok(worker) => {
                self.worker = Some(worker);
                self.phase = Phase::Capturing;
                tracing::info!("scrolling capture started");
                // Return finishes like Done while the capture runs, whatever
                // app is frontmost.
                let presses = platform::return_hotkey_events();
                platform::register_return_hotkey();
                self.finish_on_return = Some(on_first_press(presses, cx, done));
            }
            Err(error) => {
                tracing::error!("scrolling capture thread failed to start: {error}");
                cx.defer(cancel);
            }
        }
        cx.notify();
    }

    fn read_report(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Capturing {
            return;
        }
        let mut changed = false;
        let preview = {
            let Ok(mut report) = self.shared.report.lock() else {
                return;
            };
            let snapshot = Snapshot {
                lines: report.lines,
                moved: report.moved,
                slow_down: report.lost_prompt.slow_down(Instant::now()),
                lost: report.lost_prompt.shown,
                full: report.full,
                cursor_outside: report.cursor_outside,
                grab_failed: report.grab_failed,
            };
            if snapshot != self.snapshot {
                let before = self.status();
                self.snapshot = snapshot;
                let after = self.status();
                if after != before {
                    tracing::info!(status = ?after, "scrolling capture prompt");
                }
                changed = true;
            }
            if report.pointer != self.pointer {
                self.pointer = report.pointer;
                changed = true;
            }
            if let Some(end) = report.end.take() {
                self.end = Some(end);
                changed = true;
            }
            if std::mem::take(&mut report.auto_ended) && self.auto {
                self.auto = false;
                changed = true;
            }
            (report.preview_generation != self.preview_generation)
                .then(|| {
                    self.preview_generation = report.preview_generation;
                    report.preview.take()
                })
                .flatten()
        };
        if let Some((width, height, bgra)) = preview
            && let Some(buffer) = image::RgbaImage::from_raw(width, height, bgra)
        {
            self.preview = Some(Arc::new(RenderImage::new(smallvec::smallvec![
                image::Frame::new(buffer)
            ])));
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn toggle_auto(&mut self, cx: &mut Context<Self>) {
        if AUTO_ONLY || !auto_scroll_supported() || self.phase != Phase::Capturing {
            return;
        }
        if self.auto {
            self.auto = false;
        } else if scroll_events_allowed() {
            self.auto = true;
            self.auto_used = true;
        } else {
            tracing::info!("auto-scroll needs permission to post scroll events");
            // `runModal` re-enters gpui, so the alert runs from its own turn.
            cx.spawn(async move |_, _| ask_for_scroll_events()).detach();
        }
        self.shared.auto.store(self.auto, Ordering::Release);
        cx.notify();
    }
}

struct SessionWindows {
    session: gpui::Entity<ScrollSession>,
    windows: Vec<gpui::AnyWindowHandle>,
    /// Ordered in clear while the picker is still up; shown by
    /// [`end_handoff`].
    clear_until_handoff: Vec<gpui::AnyWindowHandle>,
}

impl Global for SessionWindows {}

fn open(
    region: Region,
    target: ScreenCaptureTarget,
    phase: Phase,
    first: Option<Frame>,
    cx: &mut App,
) {
    let display = region.display_bounds;
    let selection = region.local;
    let metrics = BarMetrics::measure(cx);
    let controls = if AUTO_ONLY {
        let monitor = scap_targets::Display::from_id(&region.display);
        let work = app_windows::display_work_area(monitor.as_ref(), cx)
            .map(|available| Rect {
                x: f64::from(f32::from(available.origin.x)),
                y: f64::from(f32::from(available.origin.y)),
                width: f64::from(f32::from(available.size.width)),
                height: f64::from(f32::from(available.size.height)),
            })
            .unwrap_or(display);
        session_bar_frame(display, selection, work, metrics.width)
    } else {
        controls_row(display, selection, f64::from(metrics.width))
    };
    let panels_excluded = panels_excluded_from_frames();
    #[cfg(target_os = "windows")]
    let (chosen_region, chosen_target) = (region.clone(), target.clone());
    let (region, target) = keep_controls_out(region, target, controls, panels_excluded);
    let selection = region.local;
    let preview_box = preview_frame(display, selection);
    let status_top = status_top(display, selection, controls, panels_excluded);
    let scale = scap_targets::Display::from_id(&region.display)
        .and_then(|display| {
            Some(display.physical_size()?.width() / display.logical_size()?.width())
        })
        .filter(|scale| scale.is_finite())
        .unwrap_or(1.)
        .max(1.);
    let preview_pixels = preview_box.map_or((1, 1), |(frame, _)| {
        ((frame.width * scale) as u32, (frame.height * scale) as u32)
    });
    let counter_below = preview_box
        .is_some_and(|(frame, _)| frame.bottom() + COUNTER_ROW as f64 <= display.height - 4.);

    let (wake, woken) = flume::bounded(1);
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        auto: AtomicBool::new(false),
        below_window: std::sync::atomic::AtomicU32::new(0),
        panels: Mutex::new(Vec::new()),
        backdrop_shown: AtomicBool::new(false),
        wake,
        report: Mutex::new(Report::default()),
    });
    let grabber = Grabber::new(cx);
    let session = cx.new(|cx: &mut Context<ScrollSession>| {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                let timer = cx.background_executor().timer(UI_TICK);
                futures_util::future::select(
                    std::pin::pin!(timer),
                    std::pin::pin!(woken.recv_async()),
                )
                .await;
                if this
                    .update(cx, |session, cx| session.read_report(cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        ScrollSession {
            region: region.clone(),
            target,
            shared: shared.clone(),
            grabber: Some(grabber),
            worker: None,
            preview_pixels,
            first,
            phase: Phase::Ready,
            snapshot: Snapshot::default(),
            auto: false,
            auto_used: false,
            end: None,
            preview: None,
            preview_generation: 0,
            preview_box,
            status_top,
            pointer: None,
            panels_in_region: panels_excluded,
            counter_below,
            finish_on_return: None,
            holds_bar: false,
            _tick: tick,
        }
    });

    let mut windows = Vec::new();
    let mut clear_until_handoff = Vec::new();
    let mut panels = Vec::new();
    let level = platform::target_overlay_level();
    let backdrop = {
        let session = session.clone();
        move |_: &mut Window, cx: &mut Context<Backdrop>| Backdrop::new(session, cx)
    };
    #[cfg(target_os = "linux")]
    let wayland = cap_recording::screenshot::uses_wayland_portal();
    #[cfg(target_os = "linux")]
    let backdrop = if wayland {
        open_wayland_panel(
            Rect {
                x: 0.,
                y: 0.,
                width: display.width,
                height: display.height,
            },
            &region.display,
            None,
            true,
            cx,
            backdrop,
        )
    } else {
        open_panel(display, false, true, level, cx, backdrop)
    };
    #[cfg(not(target_os = "linux"))]
    let backdrop = open_panel(display, false, true, level, cx, backdrop);
    #[cfg(target_os = "linux")]
    let mut parent = None;
    if let Some(handle) = backdrop {
        #[cfg(target_os = "linux")]
        handle
            .update(cx, |backdrop, window, cx| {
                if wayland {
                    // The pointer reaches the app through the region: the
                    // backdrop takes input only on the dim around it.
                    window.set_input_region(Some(&around(display, selection)));
                    // Escape and Return reach the session while it has the
                    // keyboard (the picker it replaces had it).
                    window.focus(&backdrop.focus, cx);
                } else {
                    platform::set_x11_shape_hole(
                        window,
                        (selection.x, selection.y, selection.width, selection.height),
                    );
                }
            })
            .ok();
        #[cfg(target_os = "linux")]
        {
            parent = Some(gpui::AnyWindowHandle::from(handle));
        }
        clear_until_handoff.push(handle.into());
        if let Some(number) = handle
            .update(cx, |_, window, _| platform::window_number(window))
            .ok()
            .flatten()
            .and_then(|number| u32::try_from(number).ok())
        {
            shared.below_window.store(number, Ordering::Release);
        }
        windows.push(handle.into());
    }
    if let Some((frame, _)) = preview_box {
        let frame = preview_window(frame, counter_below);
        let preview = {
            let session = session.clone();
            move |_: &mut Window, cx: &mut Context<Preview>| Preview::new(session, cx)
        };
        #[cfg(target_os = "linux")]
        let preview = if wayland {
            parent.and_then(|parent| {
                open_wayland_panel(frame, &region.display, Some(parent), false, cx, preview)
            })
        } else {
            open_panel(frame.offset(display), false, false, level, cx, preview)
        };
        #[cfg(not(target_os = "linux"))]
        let preview = open_panel(frame.offset(display), false, false, level, cx, preview);
        if let Some(handle) = preview {
            windows.push(handle.into());
            panels.extend(window_number(handle.into(), cx));
        }
    }
    let bar = {
        let session = session.clone();
        move |_: &mut Window, cx: &mut Context<Bar>| Bar::new(session, metrics, cx)
    };
    #[cfg(target_os = "linux")]
    let bar = if wayland {
        parent.and_then(|parent| {
            open_wayland_panel(controls, &region.display, Some(parent), true, cx, bar)
        })
    } else {
        open_panel(controls.offset(display), true, true, level, cx, bar)
    };
    #[cfg(not(target_os = "linux"))]
    let bar = open_panel(controls.offset(display), true, true, level, cx, bar);
    match bar {
        Some(handle) => {
            // Its own focus too: should the desktop give the bar the keyboard,
            // Escape and Return still reach the session.
            #[cfg(target_os = "linux")]
            if wayland {
                handle
                    .update(cx, |bar, window, cx| window.focus(&bar.focus, cx))
                    .ok();
            }
            // Windows can still refuse exclusion for this one window: then
            // the region ends above the bar, as it did before.
            #[cfg(target_os = "windows")]
            if panels_excluded
                && !handle
                    .update(cx, |_, window, _| {
                        platform::native_window(window)
                            .is_some_and(|native| platform::window_capture_hidden(&native))
                    })
                    .unwrap_or(false)
            {
                let (trimmed, trimmed_target) = keep_controls_out(
                    chosen_region.clone(),
                    chosen_target.clone(),
                    controls,
                    false,
                );
                tracing::warn!(
                    height = trimmed.local.height,
                    "scrolling capture bar is not excluded from capture; the region ends above it"
                );
                let trimmed_status = self::status_top(display, trimmed.local, controls, false);
                session.update(cx, |session, _| {
                    session.region = trimmed;
                    session.target = trimmed_target;
                    session.status_top = trimmed_status;
                    session.panels_in_region = false;
                });
            }
            windows.push(handle.into());
            clear_until_handoff.push(handle.into());
            panels.extend(window_number(handle.into(), cx));
            if let Ok(mut shared_panels) = shared.panels.lock() {
                *shared_panels = panels;
            }
        }
        None => {
            tracing::error!("scrolling capture bar failed to open");
            cx.set_global(SessionWindows {
                session,
                windows,
                clear_until_handoff,
            });
            cancel(cx);
            return;
        }
    }
    platform::register_escape_hotkey();
    cx.set_global(SessionWindows {
        session: session.clone(),
        windows,
        clear_until_handoff,
    });
    #[cfg(target_os = "linux")]
    watch_x11_keys(&session, cx);
    let (region, panels_in_region) = {
        let session = session.read(cx);
        (session.region.clone(), session.panels_in_region)
    };
    tracing::info!(
        x = region.local.x,
        y = region.local.y,
        width = region.local.width,
        height = region.local.height,
        panels_in_region,
        "scrolling capture region chosen"
    );
    if phase == Phase::Capturing {
        session.update(cx, |session, cx| session.start_capture(cx));
    }
}

fn window_number(handle: gpui::AnyWindowHandle, cx: &mut App) -> Option<u32> {
    handle
        .update(cx, |_, window, _| platform::window_number(window))
        .ok()
        .flatten()
        .and_then(|number| u32::try_from(number).ok())
}

/// The preview's panel, with a row under it for the height counter where
/// the display has room.
fn preview_window(frame: Rect, counter_below: bool) -> Rect {
    Rect {
        height: frame.height
            + if counter_below {
                COUNTER_ROW as f64
            } else {
                0.
            },
        ..frame
    }
}

/// A region as tall as the display leaves the controls inside it. Where
/// frames are not grabbed from beneath Cap's panels, the region ends above
/// them so they never enter the image.
fn keep_controls_out(
    mut region: Region,
    target: ScreenCaptureTarget,
    controls: Rect,
    panels_excluded: bool,
) -> (Region, ScreenCaptureTarget) {
    if panels_excluded {
        return (region, target);
    }
    let Some(height) = trimmed_height(region.local, controls) else {
        return (region, target);
    };
    region.local.height = height;
    let target = match target {
        ScreenCaptureTarget::Area { screen, bounds } => ScreenCaptureTarget::Area {
            screen,
            bounds: scap_targets::bounds::LogicalBounds::new(
                bounds.position(),
                scap_targets::bounds::LogicalSize::new(
                    bounds.size().width(),
                    height * region.scale,
                ),
            ),
        },
        other => other,
    };
    (region, target)
}

fn trimmed_height(selection: Rect, controls: Rect) -> Option<f64> {
    let inside = controls.y < selection.bottom() && controls.bottom() > selection.y;
    let height = (controls.y - CONTROLS_GAP as f64 / 2. - selection.y).floor();
    (inside && height >= 16.).then_some(height)
}

/// `clear_while_handing_off` orders the panel in fully clear while the
/// picker is still up; [`end_handoff`] shows it.
fn open_panel<V: Render + 'static>(
    frame: Rect,
    takes_mouse: bool,
    clear_while_handing_off: bool,
    level: isize,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> Option<WindowHandle<V>> {
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(gpui::Bounds {
                    origin: point(px(frame.x as f32), px(frame.y as f32)),
                    size: size(px(frame.width as f32), px(frame.height as f32)),
                })),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| build(window, cx)),
        )
        .inspect_err(|error| tracing::warn!("scrolling capture panel failed to open: {error:#}"))
        .ok()?;
    #[cfg(target_os = "linux")]
    {
        let _ = (frame, clear_while_handing_off, level);
        show_x11_panel(handle, takes_mouse, cx)
    }
    #[cfg(not(target_os = "linux"))]
    place_native_panel(
        handle,
        frame,
        takes_mouse,
        clear_while_handing_off,
        level,
        cx,
    )
}

/// The dim around `hole` in a backdrop that fills `display`, as the rects
/// that take the pointer (display-local points).
#[cfg(target_os = "linux")]
fn around(display: Rect, hole: Rect) -> Vec<gpui::Bounds<gpui::Pixels>> {
    [
        (0., 0., display.width, hole.y),
        (
            0.,
            hole.bottom(),
            display.width,
            display.height - hole.bottom(),
        ),
        (0., hole.y, hole.x, hole.height),
        (
            hole.right(),
            hole.y,
            display.width - hole.right(),
            hole.height,
        ),
    ]
    .into_iter()
    .filter(|(_, _, width, height)| *width > 0. && *height > 0.)
    .map(|(x, y, width, height)| gpui::Bounds {
        origin: point(px(x as f32), px(y as f32)),
        size: size(px(width as f32), px(height as f32)),
    })
    .collect()
}

// KWin can place XDG children before the fullscreen backdrop has settled.
// At 1600×900 this shifts both panels by (800, 450) and records a titlebar.
#[cfg(target_os = "linux")]
fn plasma_layer(frame: Rect, backdrop: bool) -> gpui::layer_shell::LayerShellOptions {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};

    LayerShellOptions {
        namespace: "cap-scrolling-capture".into(),
        layer: if backdrop { Layer::Top } else { Layer::Overlay },
        anchor: Anchor::TOP | Anchor::LEFT,
        exclusive_zone: Some(px(-1.)),
        margin: Some((
            px(frame.y.round() as f32),
            px(0.),
            px(0.),
            px(frame.x.round() as f32),
        )),
        keyboard_interactivity: if backdrop {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::None
        },
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
fn open_wayland_panel<V: Render + 'static>(
    frame: Rect,
    display: &DisplayId,
    parent: Option<gpui::AnyWindowHandle>,
    takes_mouse: bool,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> Option<WindowHandle<V>> {
    let size_of = size(px(frame.width as f32), px(frame.height as f32));
    let plasma = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
        desktop
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
    }) && crate::linux_controls_place::wayland_has_layer_shell();
    let (kind, bounds) = match parent {
        _ if plasma => (
            WindowKind::LayerShell(plasma_layer(frame, parent.is_none())),
            WindowBounds::Windowed(gpui::Bounds {
                origin: point(px(0.), px(0.)),
                size: size_of,
            }),
        ),
        Some(parent) => (
            WindowKind::AnchoredPopup(gpui::popup::PopupOptions {
                parent,
                anchor_rect: gpui::Bounds {
                    origin: point(px(frame.x as f32), px(frame.y as f32)),
                    size: size(px(1.), px(1.)),
                },
                anchor: gpui::popup::PopupAnchor::TopLeft,
                gravity: gpui::popup::PopupGravity::BottomRight,
                constraint_adjustment: gpui::popup::PopupConstraintAdjustment::empty(),
                offset: point(px(0.), px(0.)),
                grab: false,
            }),
            WindowBounds::Windowed(gpui::Bounds {
                origin: point(px(0.), px(0.)),
                size: size_of,
            }),
        ),
        None => (
            WindowKind::PopUp,
            WindowBounds::Fullscreen(gpui::Bounds {
                origin: point(px(0.), px(0.)),
                size: size_of,
            }),
        ),
    };
    let display_id = scap_targets::Display::from_id(display)
        .and_then(|display| crate::app_windows::gpui_display_id(Some(&display), cx));
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                display_id,
                app_id: Some(crate::app_windows::app_id().into()),
                titlebar: None,
                kind,
                focus: false,
                show: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| build(window, cx)),
        )
        .inspect_err(|error| tracing::warn!("scrolling capture panel failed to open: {error:#}"))
        .ok()?;
    if !takes_mouse {
        handle
            .update(cx, |_, window, _| {
                crate::linux_input::set_click_through(window, true)
            })
            .ok();
    }
    Some(handle)
}

/// gpui has placed the panel already (an override-redirect window); it
/// shows once the mouse can go through it, where it must.
#[cfg(target_os = "linux")]
fn show_x11_panel<V: Render + 'static>(
    handle: WindowHandle<V>,
    takes_mouse: bool,
    cx: &mut App,
) -> Option<WindowHandle<V>> {
    let shown = handle
        .update(cx, |_, window, _| {
            let ready = takes_mouse || platform::set_x11_click_through(window, true);
            if ready {
                window.activate_window();
            } else {
                window.remove_window();
            }
            ready
        })
        .unwrap_or(false);
    if !shown {
        tracing::warn!("scrolling capture panel could not let the mouse through");
    }
    shown.then_some(handle)
}

#[cfg(not(target_os = "linux"))]
fn place_native_panel<V: Render + 'static>(
    handle: WindowHandle<V>,
    frame: Rect,
    takes_mouse: bool,
    clear_while_handing_off: bool,
    level: isize,
    cx: &mut App,
) -> Option<WindowHandle<V>> {
    let close = |cx: &mut App| {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    };
    let Some(native) = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten()
    else {
        close(cx);
        return None;
    };
    // macOS grabs frames from beneath the backdrop, so the panels stay
    // visible to screen recordings there, as the rest of the screen does.
    if !IN_REGION_PANELS {
        platform::set_window_capture_hidden(&native, true);
    }
    if !takes_mouse && !platform::set_window_click_through(&native, true) {
        tracing::warn!("scrolling capture panel could not let the mouse through");
        close(cx);
        return None;
    }
    // AppKit re-enters gpui as it orders the panel in, so that runs from a
    // fresh turn with nothing borrowed (see `platform::place_overlay_panel`).
    cx.spawn(async move |cx| {
        let open = cx.update(|cx| handle.update(cx, |_, _, _| ()).is_ok());
        if !open {
            return;
        }
        if clear_while_handing_off && HANDING_OFF.load(Ordering::Acquire) {
            platform::set_panel_clear(&native, true);
        }
        platform::place_overlay_panel(&native, frame.x, frame.y, frame.width, frame.height, level);
        cx.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    platform::kick_display_link(window);
                    window.refresh();
                })
                .ok();
        });
    })
    .detach();
    Some(handle)
}

fn escape_still_needed(cx: &App) -> bool {
    cx.has_global::<SessionWindows>()
        || crate::target_overlay::TargetSelect::global(cx)
            .read(cx)
            .mode
            .is_some()
}

/// X11 has no global Escape or Return hotkey: while this session is up, a
/// fresh press of either is read from the keyboard, whichever window has it.
/// Escape cancels; Return finishes like Done once the capture runs. No
/// session window handles these keys itself, so nothing sees them twice.
#[cfg(target_os = "linux")]
fn watch_x11_keys(session: &gpui::Entity<ScrollSession>, cx: &mut App) {
    if cap_recording::screenshot::uses_wayland_portal() {
        return;
    }
    let id = session.entity_id();
    let session = session.downgrade();
    cx.spawn(async move |cx| {
        // A key already down as the session opens is not a press.
        let mut was = (true, true);
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
            let keys = (
                crate::x11_query::escape_held(),
                crate::x11_query::enter_held(),
            );
            let pressed = (keys.0 && !was.0, keys.1 && !was.1);
            was = keys;
            let ended = cx.update(|cx| {
                let current = cx
                    .try_global::<SessionWindows>()
                    .map(|windows| windows.session.entity_id());
                if current != Some(id) {
                    return true;
                }
                if pressed.0 {
                    tracing::info!("scrolling capture: Escape");
                    escape(cx);
                    return true;
                }
                let capturing = session
                    .upgrade()
                    .is_some_and(|session| session.read(cx).phase == Phase::Capturing);
                if pressed.1 && capturing {
                    tracing::info!("scrolling capture: Return");
                    done(cx);
                    return true;
                }
                false
            });
            if ended {
                break;
            }
        }
    })
    .detach();
}

fn close_windows(cx: &mut App) -> Option<gpui::Entity<ScrollSession>> {
    end_handoff(cx);
    let (session, windows) = cx
        .try_global::<SessionWindows>()
        .map(|current| (current.session.clone(), current.windows.clone()))?;
    cx.remove_global::<SessionWindows>();
    platform::unregister_return_hotkey();
    // Wayland requires the newest popup to close first and its parent to close last.
    for handle in windows.into_iter().rev() {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    if !escape_still_needed(cx) {
        platform::unregister_escape_hotkey();
    }
    Some(session)
}

/// Whether this capture holds the desktop icons hidden ("while capturing"),
/// from the session opening until it is done or cancelled.
static ICONS_HELD: AtomicBool = AtomicBool::new(false);

fn hold_desktop_icons(cx: &mut App) {
    if crate::desktop_icons::hide_while_capturing() && !ICONS_HELD.swap(true, Ordering::AcqRel) {
        let _ = crate::desktop_icons::begin_capture(cx);
    }
}

fn release_desktop_icons(cx: &mut App) {
    if ICONS_HELD.swap(false, Ordering::AcqRel) {
        crate::desktop_icons::end_capture(cx);
    }
}

fn cancel(cx: &mut App) {
    // Done already took the capture; its panels go once it is held on screen.
    let finishing = cx
        .try_global::<SessionWindows>()
        .is_some_and(|windows| windows.session.read(cx).phase == Phase::Finishing);
    if finishing {
        return;
    }
    let Some(session) = close_windows(cx) else {
        return;
    };
    FROM_LINK.store(false, Ordering::Release);
    release_desktop_icons(cx);
    if session.update(cx, |session, _| std::mem::take(&mut session.holds_bar)) {
        crate::controls_window::hold_for_scrolling(false, cx);
    }
    session.update(cx, |session, _| {
        session.shared.stop.store(true, Ordering::Release);
        session.worker.take();
    });
    tracing::info!("scrolling capture cancelled");
    crate::recordings_overlay::screenshot_captured(None, cx);
    app_windows::dismiss_target_overlays(cx);
}

fn ended_empty(end: Option<AutoEnd>, snapshot: Snapshot) -> bool {
    AUTO_ONLY && end.is_some() && !snapshot.moved && snapshot.lines == 0
}

fn card_preview(image: &image::RgbImage, width: u32, height: u32) -> Arc<RenderImage> {
    let scale = (image.width() as f64 / width as f64).min(image.height() as f64 / height as f64);
    let left = (image.width() as f64 - width as f64 * scale) * 0.5;
    let top = (image.height() as f64 - height as f64 * scale) * 0.5;
    let pixels = image::RgbaImage::from_fn(width, height, |x, y| {
        let x = (left + (x as f64 + 0.5) * scale) as u32;
        let y = (top + (y as f64 + 0.5) * scale) as u32;
        let [r, g, b] = image.get_pixel(x, y).0;
        image::Rgba([b, g, r, 255])
    });
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        pixels
    )]))
}

fn done(cx: &mut App) {
    let Some(session) = cx
        .try_global::<SessionWindows>()
        .map(|windows| windows.session.clone())
    else {
        return;
    };
    let current = session.read(cx);
    if ended_empty(current.end, current.snapshot) {
        cancel(cx);
        return;
    }
    let worker = session.update(cx, |session, cx| {
        if session.phase != Phase::Capturing {
            return None;
        }
        session.phase = Phase::Finishing;
        session.auto = false;
        session.shared.auto.store(false, Ordering::Release);
        session.shared.stop.store(true, Ordering::Release);
        cx.notify();
        session.worker.take()
    });
    let Some(worker) = worker else {
        return;
    };
    let target = session.read(cx).target.clone();
    let holds_bar = session.update(cx, |session, _| std::mem::take(&mut session.holds_bar));
    let after = FROM_LINK
        .swap(false, Ordering::AcqRel)
        .then_some(crate::screenshot_entry::AfterCapture::Link(None));
    let turn = app_windows::CaptureTurn::current(cx);
    let start = Instant::now();
    let pending = if AUTO_ONLY {
        crate::screenshot_card::PendingCapture::begin(after, turn, cx)
    } else {
        None
    };
    let size = pending.as_ref().map(|row| row.preview_size(cx));
    let task = cx.background_executor().spawn(async move {
        let stitcher = worker.join().ok()?;
        let stitched = stitcher.finish()?;
        tracing::info!(
            width = stitched.width,
            height = stitched.height,
            "scrolling capture stitched"
        );
        let image = image::RgbImage::from_raw(stitched.width, stitched.height, stitched.rgb)?;
        let preview = size.map(|(width, height)| card_preview(&image, width, height));
        Some((image::DynamicImage::ImageRgb8(image), preview))
    });
    let close = cx.spawn(async move |cx| {
        cx.background_executor().timer(DONE_HOLD).await;
        cx.update(|cx| {
            close_windows(cx);
        });
    });
    cx.spawn(async move |cx| {
        let result = task.await.map(|(image, preview)| {
            cx.update(|cx| {
                if let (Some(row), Some(preview)) = (&pending, preview) {
                    row.preview(preview, cx);
                }
                tracing::info!(
                    elapsed_ms = start.elapsed().as_millis(),
                    "scrolling capture ready to write"
                );
                crate::screenshot::write_scrolling(image, target.clone(), cx)
            })
        });
        close.await;
        cx.update(|cx| {
            release_desktop_icons(cx);
            if holds_bar {
                crate::controls_window::hold_for_scrolling(false, cx);
            }
        });
        cx.update(|cx| {
            let pending = if AUTO_ONLY {
                pending
            } else {
                crate::screenshot_card::PendingCapture::begin(after, turn, cx)
            };
            match result {
                Some(write) => {
                    crate::screenshot::deliver_scrolling(write, target, after, pending, turn, cx)
                }
                None => {
                    if let Some(row) = pending {
                        row.fail(cx);
                    }
                    tracing::error!("scrolling capture produced no image");
                    app_windows::screenshot_finished(
                        crate::screenshot::Delivery {
                            turn: Some(turn),
                            ..Default::default()
                        },
                        None,
                        false,
                        None,
                        crate::capture_overlay::CaptureOptions::default(),
                        Vec::new(),
                        cx,
                    );
                }
            }
        });
    })
    .detach();
}

fn on_first_press(
    presses: flume::Receiver<()>,
    cx: &mut App,
    finish: impl FnOnce(&mut App) + 'static,
) -> Task<()> {
    cx.spawn(async move |cx| {
        if presses.recv_async().await.is_ok() {
            cx.update(finish);
        }
    })
}

fn with_session(
    cx: &mut App,
    update: impl FnOnce(&mut ScrollSession, &mut Context<ScrollSession>),
) {
    if let Some(session) = cx
        .try_global::<SessionWindows>()
        .map(|windows| windows.session.clone())
    {
        session.update(cx, update);
    }
}

const LIGHT_PILL: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 1.,
    a: 0.72,
};
const DARK_PILL: gpui::Hsla = gpui::Hsla {
    h: 0.67,
    s: 0.02,
    l: 0.172,
    a: 0.86,
};
const DARK_TEXT: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 0.12,
    a: 1.,
};
const LIGHT_TEXT: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 1.,
    a: 1.,
};

fn pill(text: &'static str, light: bool) -> gpui::Div {
    div()
        .h(px(STATUS_HEIGHT))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded_full()
        .bg(if light { LIGHT_PILL } else { DARK_PILL })
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if light { DARK_TEXT } else { LIGHT_TEXT })
        .font_family(crate::theme::UI_FONT)
        .locale_font()
        .child(text)
}

/// Wayland gives an app no global keys: Escape and Return reach the session
/// through whichever panel has keyboard focus. X11 reads them in
/// `watch_x11_keys` instead, so neither key is handled twice.
#[cfg(target_os = "linux")]
fn wayland_keys(root: gpui::Div, focus: &gpui::FocusHandle) -> gpui::Div {
    if !cap_recording::screenshot::uses_wayland_portal() {
        return root;
    }
    root.track_focus(focus)
        .on_key_down(|event: &gpui::KeyDownEvent, _, cx| {
            let Some(phase) = cx
                .try_global::<SessionWindows>()
                .map(|windows| windows.session.read(cx).phase)
            else {
                return;
            };
            match key_action(&event.keystroke.key, event.is_held, phase) {
                Some(KeyAction::Cancel) => {
                    tracing::info!("scrolling capture: Escape");
                    cx.defer(|cx| {
                        escape(cx);
                    });
                }
                Some(KeyAction::Finish) => {
                    tracing::info!("scrolling capture: Return");
                    cx.defer(done);
                }
                None => {}
            }
        })
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq)]
enum KeyAction {
    Cancel,
    Finish,
}

/// Escape cancels; Return finishes like Done once the capture runs, as the
/// X11 watcher and macOS's hotkeys do. A held key is not a fresh press.
#[cfg(target_os = "linux")]
fn key_action(key: &str, held: bool, phase: Phase) -> Option<KeyAction> {
    match key {
        _ if held => None,
        "escape" => Some(KeyAction::Cancel),
        "enter" if phase == Phase::Capturing => Some(KeyAction::Finish),
        _ => None,
    }
}

struct Backdrop {
    session: gpui::Entity<ScrollSession>,
    #[cfg(target_os = "linux")]
    focus: gpui::FocusHandle,
}

impl Backdrop {
    fn new(session: gpui::Entity<ScrollSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            #[cfg(target_os = "linux")]
            focus: cx.focus_handle(),
        }
    }
}

impl Render for Backdrop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The picker's dim hands over once this one's first frame on screen
        // has been presented.
        let shown_before = self
            .session
            .read(cx)
            .shared
            .backdrop_shown
            .load(Ordering::Acquire);
        #[cfg(target_os = "linux")]
        let visible = shown_before
            || platform::x11_window_viewable(window)
            || window.wayland_surface().is_some();
        #[cfg(not(target_os = "linux"))]
        let visible = {
            let _ = shown_before;
            platform::window_is_visible(window)
        };
        if visible {
            let shared = &self.session.read(cx).shared;
            shared.backdrop_shown.store(true, Ordering::Release);
            if HANDING_OFF.load(Ordering::Acquire) {
                window.on_next_frame(|_, cx| cx.defer(end_handoff));
            }
        }
        let session = self.session.read(cx);
        let display = session.region.display_bounds;
        let s = session.region.local;
        let band = |x: f64, y: f64, w: f64, h: f64| {
            div()
                .absolute()
                .left(px(x as f32))
                .top(px(y as f32))
                .w(px(w.max(0.) as f32))
                .h(px(h.max(0.) as f32))
                .bg(DIM)
        };
        let bands = [
            band(0., 0., display.width, s.y),
            band(0., s.bottom(), display.width, display.height - s.bottom()),
            band(0., s.y, s.x, s.height),
            band(s.right(), s.y, display.width - s.right(), s.height),
        ];
        let status = session.status();
        let at_pointer = matches!(status, Status::SlowDown | Status::ScrollBack);
        let slow_down_at = session
            .pointer
            .filter(|_| at_pointer && IN_REGION_PANELS)
            .zip(status.text())
            .map(|((x, y), text)| (x - display.x, y - display.y, text));
        let root = div().size_full().relative().children(bands);
        #[cfg(target_os = "linux")]
        let root = wayland_keys(root, &self.focus);
        if let Some((x, y, text)) = slow_down_at {
            return root.child(
                div()
                    .absolute()
                    .left(px((x - SLOW_DOWN_ANCHOR.0) as f32))
                    .top(px((y - SLOW_DOWN_ANCHOR.1) as f32))
                    .min_w(px(SLOW_DOWN_SIZE.0))
                    .h(px(SLOW_DOWN_SIZE.1))
                    .px(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(gpui::rgb(0x4d4d4d))
                    .text_size(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(LIGHT_TEXT)
                    .font_family(crate::theme::UI_FONT)
                    .locale_font()
                    .child(text),
            );
        }
        if AUTO_ONLY && session.end.is_some() {
            return root;
        }
        let status_pill = status.text().zip(session.status_top).map(|(text, top)| {
            div()
                .absolute()
                .left(px(s.x as f32))
                .w(px(s.width as f32))
                .top(px(top as f32))
                .flex()
                .justify_center()
                .child(pill(text, status == Status::MoveCursorHere))
        });
        root.children(status_pill)
    }
}

struct Preview {
    session: gpui::Entity<ScrollSession>,
    painted: Option<Arc<RenderImage>>,
    shown_at: Option<Instant>,
    /// Redraws at the display rate while the fade runs (it is never key).
    frames: crate::motion::Driver,
}

impl Preview {
    fn new(session: gpui::Entity<ScrollSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            painted: None,
            shown_at: None,
            frames: crate::motion::Driver::default(),
        }
    }
}

/// Whether `window` is on screen: X11's map state on Linux, where the
/// platform query has no answer. A Wayland window has no map state to read;
/// it is shown once it has a surface, as the backdrop counts it.
fn on_screen(window: &Window) -> bool {
    #[cfg(target_os = "linux")]
    {
        platform::x11_window_viewable(window) || window.wayland_surface().is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        platform::window_is_visible(window)
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let image = session.preview.clone();
        let preview_box = session.preview_box;
        let lines = session.snapshot.lines;
        let below = session.counter_below;
        let side = preview_box.map_or(Side::Right, |(_, side)| side);
        if let Some(previous) = self.painted.take()
            && image
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(&previous, current))
        {
            let _ = window.drop_image(previous);
        }
        self.painted = image.clone();
        let mut first_frame = false;
        // The fade starts once the window is on screen.
        if image.is_some() && self.shown_at.is_none() && on_screen(window) {
            self.shown_at = Some(Instant::now());
            first_frame = true;
            tracing::info!("scrolling capture preview shown");
            #[cfg(target_os = "macos")]
            if let Some(native) = platform::native_window(window) {
                // AppKit re-enters gpui as the alpha changes.
                cx.defer(move |_| {
                    platform::fade_in_native(&native, PREVIEW_FADE, PREVIEW_EASE, || {})
                });
                window.request_animation_frame();
            }
        }
        // macOS fades the whole window in; its first frame stays clear until
        // the window's alpha has dropped.
        let mut moving = false;
        let fade = self.shown_at.map_or(0., |shown| {
            if cfg!(target_os = "macos") {
                return if first_frame { 0. } else { 1. };
            }
            let t = shown.elapsed().as_secs_f32() / PREVIEW_FADE.as_secs_f32();
            if t < 1. {
                window.request_animation_frame();
                moving = true;
            }
            ease(t, PREVIEW_EASE)
        });
        if moving {
            self.frames.keep_moving(cx);
        }
        let (box_width, box_height) = preview_box
            .map_or((PREVIEW_WIDTH, PREVIEW_MIN_HEIGHT), |(frame, _)| {
                (frame.width as f32, frame.height as f32)
            });
        let counter = (lines > 0 && image.is_some()).then(|| height_counter(lines).opacity(fade));
        let (counter_inside, counter_below) = if below {
            (None, counter)
        } else {
            (counter, None)
        };
        let element = image.map(|image| {
            let size = image.size(0);
            let scale = window.scale_factor().max(1.);
            let natural_w = size.width.0 as f32 / scale;
            let natural_h = size.height.0 as f32 / scale;
            let fit = (box_width / natural_w).min(box_height / natural_h);
            img(image)
                .w(px(natural_w * fit))
                .h(px(natural_h * fit))
                .opacity(fade)
                .shadow_md()
        });
        // Under the image, on the side it hugs the selection from.
        let image_side = |row: gpui::Div| {
            row.flex()
                .when(side == Side::Left, |this| this.justify_end())
                .when(side == Side::Right, |this| this.justify_start())
        };
        let images = div()
            .w(px(box_width))
            .h(px(box_height))
            .relative()
            .flex()
            .flex_col()
            .justify_end()
            .when(side == Side::Left, |this| this.items_end())
            .when(side == Side::Right, |this| this.items_start())
            .children(element)
            .children(counter_inside.map(|counter| {
                image_side(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(6.))
                        .px(px(6.)),
                )
                .child(counter)
            }));
        div().size_full().flex().flex_col().child(images).children(
            counter_below
                .map(|counter| image_side(div().h(px(COUNTER_ROW)).pt(px(2.))).child(counter)),
        )
    }
}

/// The stitched image's length so far, as the label under the preview.
fn height_counter(lines: usize) -> gpui::Div {
    div()
        .h(px(18.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .bg(gpui::rgba(0x141416e0))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(LIGHT_TEXT)
        .font_family(crate::theme::UI_FONT)
        .child(format!("{} px", group_digits(lines)))
}

fn group_digits(value: usize) -> String {
    let separator = match crate::i18n::current() {
        crate::i18n::Locale::De | crate::i18n::Locale::Es => '.',
        crate::i18n::Locale::Fr => '\u{202f}',
        _ => ',',
    };
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(separator);
        }
        out.push(digit);
    }
    out
}

struct Bar {
    metrics: BarMetrics,
    session: gpui::Entity<ScrollSession>,
    #[cfg(target_os = "linux")]
    focus: gpui::FocusHandle,
}

impl Bar {
    fn new(
        session: gpui::Entity<ScrollSession>,
        metrics: BarMetrics,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            metrics,
            session,
            #[cfg(target_os = "linux")]
            focus: cx.focus_handle(),
        }
    }
}

const HUD_FILL: u32 = 0x28292b;
const HUD_LINE: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 1.,
    a: 0.12,
};
const HUD_HINT: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 1.,
    a: 0.65,
};
const HUD_INK: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 1.,
    a: 0.92,
};
/// Return finishes a capture: a global hotkey on macOS, the key watcher on
/// X11 and the focused panels on Wayland. Windows has none, so no hint there.
const RETURN_FINISHES: bool = cfg!(any(target_os = "macos", target_os = "linux"));

fn text_width(text: &str, size: f32, weight: FontWeight, cx: &App) -> f32 {
    let system = cx.text_system();
    let font = gpui::Font {
        weight,
        ..gpui::font(crate::theme::UI_FONT)
    };
    let id = system.resolve_font(&font);
    text.chars()
        .map(|ch| {
            system
                .advance(id, px(size), ch)
                .map_or(size, |advance| f32::from(advance.width))
        })
        .sum()
}

fn start_label() -> &'static str {
    if cfg!(target_os = "macos") {
        tr::scrolling_capture::start_auto()
    } else {
        tr::scrolling_capture::start_capture()
    }
}

fn auto_labels(phase: Phase, end: Option<AutoEnd>, moved: bool) -> (&'static str, &'static str) {
    use tr::scrolling_capture as text;
    if phase == Phase::Ready {
        return (text::menu(), text::start_auto());
    }
    let hint = match end {
        None => text::scrolling_now(),
        Some(AutoEnd::Bottom) => text::end_reached(),
        Some(AutoEnd::Full) => text::full(),
        Some(AutoEnd::Lost) if moved => text::paused(),
        Some(AutoEnd::Lost | AutoEnd::NoMovement) => text::no_movement(),
        Some(AutoEnd::GrabFailed) => text::grab_failed(),
        Some(AutoEnd::PostFailed) => text::changed_target(),
    };
    let action = match end {
        None => text::stop_capture(),
        Some(_) if !moved => text::save_frame(),
        Some(AutoEnd::Bottom | AutoEnd::Full) => text::done(),
        Some(_) => text::save_progress(),
    };
    (hint, action)
}

#[derive(Clone, Copy)]
struct BarMetrics {
    width: f32,
    primary_width: f32,
}

impl BarMetrics {
    fn measure(cx: &App) -> Self {
        let measure = |label: &str, weight| text_width(label, BAR_TEXT, weight, cx);
        let hint = [
            tr::scrolling_capture::menu(),
            tr::scrolling_capture::scrolling_now(),
            tr::scrolling_capture::end_reached(),
            tr::scrolling_capture::no_movement(),
            tr::scrolling_capture::paused(),
            tr::scrolling_capture::changed_target(),
            tr::scrolling_capture::full(),
            tr::scrolling_capture::grab_failed(),
        ];
        let hints = if AUTO_ONLY {
            hint.as_slice()
        } else {
            &[
                tr::scrolling_capture::menu(),
                tr::scrolling_capture::bar_hint(),
            ]
        };
        let hint_width = hints
            .iter()
            .map(|label| measure(label, FontWeight::NORMAL))
            .fold(0., f32::max)
            + 16.;
        let actions = [
            start_label(),
            tr::scrolling_capture::done(),
            tr::scrolling_capture::save_frame(),
            tr::scrolling_capture::stop_capture(),
            tr::scrolling_capture::save_progress(),
            tr::common::close(),
        ];
        let longest = actions[..if AUTO_ONLY { actions.len() } else { 3 }]
            .iter()
            .map(|label| measure(label, FontWeight::SEMIBOLD))
            .fold(0., f32::max);
        let primary_width = crate::ui::hud::primary_button_width(
            longest,
            RETURN_FINISHES.then(|| measure(crate::ui::hud::RETURN_KEY, FontWeight::NORMAL)),
        )
        .ceil();
        let cancel_width = measure(tr::scrolling_capture::cancel(), FontWeight::MEDIUM) + 20.;
        let auto_width = if !AUTO_ONLY && auto_scroll_supported() {
            measure(tr::scrolling_capture::auto_scroll(), FontWeight::MEDIUM).max(measure(
                tr::scrolling_capture::auto_scroll_stop(),
                FontWeight::MEDIUM,
            )) + 20.
                + BAR_GAP
        } else {
            0.
        };
        let divider = 1. + 8.;
        let spacing = 3. * BAR_GAP + 2. * BAR_PADDING + 2. + 8.;
        Self {
            width: (hint_width + divider + cancel_width + auto_width + primary_width + spacing)
                .ceil(),
            primary_width,
        }
    }

    fn primary(
        self,
        id: &'static str,
        label: &'static str,
        return_hint: bool,
    ) -> gpui::Stateful<gpui::Div> {
        hud_button(id, label, true)
            .w(px(self.primary_width))
            .justify_center()
            .gap(px(6.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(return_hint, |button| {
                button.child(div().text_color(HUD_HINT).child(crate::ui::hud::RETURN_KEY))
            })
    }

    fn toolbar(
        self,
        hint: &'static str,
        cancel: Option<gpui::Stateful<gpui::Div>>,
        auto: Option<gpui::Stateful<gpui::Div>>,
        primary: gpui::Stateful<gpui::Div>,
    ) -> gpui::Div {
        div()
            .w(px(self.width))
            .max_w_full()
            .h(px(BAR_HEIGHT))
            .px(px(BAR_PADDING))
            .flex()
            .items_center()
            .gap(px(BAR_GAP))
            .rounded(px(12.))
            .border_1()
            .border_color(HUD_LINE)
            .bg(gpui::rgb(HUD_FILL))
            .shadow_md()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .child(
                div()
                    .px(px(8.))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(BAR_TEXT))
                    .text_color(HUD_HINT)
                    .child(hint),
            )
            .child(div().mx(px(4.)).w(px(1.)).h(px(20.)).bg(HUD_LINE))
            .children(cancel)
            .children(auto)
            .child(primary)
    }
}

fn hud_button(id: &'static str, text: &'static str, emphasized: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(text)
        .h(px(BAR_BUTTON_HEIGHT))
        .px(px(10.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(8.))
        .when(emphasized, |this| this.bg(gpui::hsla(0., 0., 1., 0.14)))
        .hover(move |style| style.bg(gpui::hsla(0., 0., 1., if emphasized { 0.18 } else { 0.08 })))
        .active(|style| style.bg(gpui::hsla(0., 0., 1., 0.24)))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(px(BAR_TEXT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(HUD_INK)
        .child(text)
}

fn cancel_button() -> gpui::Stateful<gpui::Div> {
    hud_button(
        "scrolling-capture-cancel",
        tr::scrolling_capture::cancel(),
        false,
    )
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let phase = session.phase;
        let auto = session.auto;
        let offered = offers_auto_scroll(phase, auto, session.auto_used, session.snapshot.moved);
        let (hint, action) = if AUTO_ONLY {
            auto_labels(phase, session.end, session.snapshot.moved)
        } else {
            (
                tr::scrolling_capture::bar_hint(),
                tr::scrolling_capture::done(),
            )
        };
        let empty = ended_empty(session.end, session.snapshot);
        let primary = match phase {
            Phase::Ready => self
                .metrics
                .primary("scrolling-capture-start", start_label(), false)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.session
                        .update(cx, |session, cx| session.start_capture(cx));
                })),
            Phase::Capturing | Phase::Finishing => {
                let label = if empty {
                    tr::common::close()
                } else if AUTO_ONLY {
                    action
                } else if session.status() == Status::NoOverlap {
                    tr::scrolling_capture::save_frame()
                } else {
                    tr::scrolling_capture::done()
                };
                self.metrics
                    .primary(
                        "scrolling-capture-done",
                        label,
                        RETURN_FINISHES && phase == Phase::Capturing,
                    )
                    .on_click(|_, _, cx| cx.defer(done))
            }
        };
        let toggle = offered.then(|| {
            hud_button(
                "scrolling-capture-auto",
                if auto {
                    tr::scrolling_capture::auto_scroll_stop()
                } else {
                    tr::scrolling_capture::auto_scroll()
                },
                auto,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.session
                    .update(cx, |session, cx| session.toggle_auto(cx));
            }))
        });
        let cancel = (!empty).then(|| cancel_button().on_click(|_, _, cx| cx.defer(cancel)));
        let pill = self.metrics.toolbar(hint, cancel, toggle, primary);
        let root = div().size_full().flex().items_center().justify_center();
        #[cfg(target_os = "linux")]
        let root = wayland_keys(root, &self.focus);
        root.child(pill)
    }
}

/// `CAP_GPUI_AUTO_SCROLLING=x,y,width,height[,auto][,done=SECONDS]`: takes
/// that area of the primary display as if it were drawn (the picker drops
/// synthetic drags), presses Start, optionally Auto-Scroll, and Done after
/// the given time.
#[cfg(debug_assertions)]
pub fn drive_from_env(cx: &mut App) {
    let Ok(spec) = std::env::var("CAP_GPUI_AUTO_SCROLLING") else {
        return;
    };
    let Some(plan) = HarnessPlan::parse(&spec) else {
        tracing::warn!(%spec, "CAP_GPUI_AUTO_SCROLLING not understood");
        return;
    };
    cx.spawn(async move |cx| {
        let wait = |ms: u64| cx.background_executor().timer(Duration::from_millis(ms));
        wait(3000).await;
        cx.update(start);
        wait(1500).await;
        cx.update(|cx| {
            let crop = crate::target_overlay::AreaRect {
                x: plan.area.x as f32,
                y: plan.area.y as f32,
                width: plan.area.width as f32,
                height: plan.area.height as f32,
            };
            app_windows::seed_area_selection(None, crop, cx);
        });
        wait(2000).await;
        cx.update(|cx| {
            app_windows::start_from_overlay(None, cx);
        });
        if plan.auto && !AUTO_ONLY {
            wait(1000).await;
            cx.update(|cx| with_session(cx, |session, cx| session.toggle_auto(cx)));
        }
        if let Some(seconds) = plan.done_after {
            cx.background_executor()
                .timer(Duration::from_secs_f64(seconds))
                .await;
            cx.update(done);
        }
    })
    .detach();
}

#[cfg(any(debug_assertions, test))]
#[derive(Clone, Debug, PartialEq)]
struct HarnessPlan {
    area: Rect,
    auto: bool,
    done_after: Option<f64>,
}

#[cfg(any(debug_assertions, test))]
impl HarnessPlan {
    fn parse(spec: &str) -> Option<Self> {
        let mut parts = spec.split(',').map(str::trim);
        let mut number = || parts.next()?.parse::<f64>().ok();
        let area = Rect {
            x: number()?,
            y: number()?,
            width: number()?,
            height: number()?,
        };
        let mut plan = Self {
            area,
            auto: false,
            done_after: None,
        };
        for part in spec.split(',').skip(4).map(str::trim) {
            if part == "auto" {
                plan.auto = true;
            } else if let Some(seconds) = part.strip_prefix("done=") {
                plan.done_after = Some(seconds.parse().ok()?);
            } else {
                return None;
            }
        }
        Some(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn plasma_places_panels_from_the_output_origin_and_only_the_backdrop_takes_keys() {
        use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer};
        let bar = Rect {
            x: 61.,
            y: 774.,
            width: 773.,
            height: 44.,
        };
        let options = plasma_layer(bar, false);
        assert!(matches!(options.layer, Layer::Overlay));
        assert_eq!(options.anchor, Anchor::TOP | Anchor::LEFT);
        assert_eq!(options.exclusive_zone, Some(px(-1.)));
        assert_eq!(options.margin, Some((px(774.), px(0.), px(0.), px(61.))));
        assert_eq!(options.keyboard_interactivity, KeyboardInteractivity::None);
        let display = Rect {
            x: 0.,
            y: 0.,
            width: 1600.,
            height: 900.,
        };
        let backdrop = plasma_layer(display, true);
        assert!(matches!(backdrop.layer, Layer::Top));
        assert_eq!(
            backdrop.keyboard_interactivity,
            KeyboardInteractivity::Exclusive
        );
        assert_eq!(backdrop.margin, Some((px(0.), px(0.), px(0.), px(0.))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_panels_cancel_on_escape_and_finish_on_return_while_capturing() {
        for phase in [Phase::Ready, Phase::Capturing, Phase::Finishing] {
            assert_eq!(key_action("escape", false, phase), Some(KeyAction::Cancel));
            assert_eq!(key_action("escape", true, phase), None);
            assert_eq!(key_action("a", false, phase), None);
            assert_eq!(key_action("space", false, phase), None);
        }
        assert_eq!(
            key_action("enter", false, Phase::Capturing),
            Some(KeyAction::Finish)
        );
        assert_eq!(key_action("enter", true, Phase::Capturing), None);
        assert_eq!(key_action("enter", false, Phase::Ready), None);
        assert_eq!(key_action("enter", false, Phase::Finishing), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_shows_the_return_hint() {
        assert!(std::hint::black_box(RETURN_FINISHES));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_scroll_posts_about_one_wheel_click_per_sixty_points() {
        assert_eq!(x11::clicks_for(40), (5, 1));
        assert_eq!(x11::clicks_for(90), (5, 2));
        assert_eq!(x11::clicks_for(300), (5, 5));
        assert_eq!(x11::clicks_for(10_000), (5, 6));
        assert_eq!(x11::clicks_for(-120), (4, 2));
        // At least one click, whatever the size.
        assert_eq!(x11::clicks_for(0), (5, 1));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_disc_shape_covers_the_ring_and_nothing_past_it() {
        let rows = crate::platform::disc_rows((100, 80), 60);
        assert_eq!(rows.len(), 120);
        let area: i64 = rows.iter().map(|rect| i64::from(rect.width)).sum();
        let disc = std::f64::consts::PI * 60. * 60.;
        assert!((area as f64 - disc).abs() < disc * 0.01, "{area}");
        for rect in &rows {
            assert_eq!(rect.height, 1);
            // Every pixel centre of a row lies inside the circle, give or take
            // the half pixel rounding takes.
            let dy = f64::from(rect.y) + 0.5 - 80.;
            for x in [rect.x, rect.x + rect.width as i16 - 1] {
                let dx = f64::from(x) + 0.5 - 100.;
                assert!((dx * dx + dy * dy).sqrt() <= 60.5, "{rect:?}");
            }
        }
        // The widest rows meet the bounding square's sides.
        assert!(rows.iter().any(|rect| rect.x == 40 && rect.width == 120));
        assert!(crate::platform::disc_rows((10, 10), 0).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_backdrop_shape_is_the_window_less_the_region() {
        let area = |rects: &[x11rb::protocol::xproto::Rectangle]| -> i64 {
            rects
                .iter()
                .map(|rect| i64::from(rect.width) * i64::from(rect.height))
                .sum()
        };
        let rects = crate::platform::rects_around((1920, 1080), (600, 300, 400, 300));
        assert_eq!(rects.len(), 4);
        assert_eq!(area(&rects), 1920 * 1080 - 400 * 300);
        // No rectangle covers any pixel of the hole.
        for rect in &rects {
            let (x0, y0) = (i32::from(rect.x), i32::from(rect.y));
            let (x1, y1) = (x0 + i32::from(rect.width), y0 + i32::from(rect.height));
            assert!(
                x1 <= 600 || x0 >= 1000 || y1 <= 300 || y0 >= 600,
                "{rect:?}"
            );
        }
        // A hole at an edge leaves no empty bands; one past the window is clipped.
        let rects = crate::platform::rects_around((1920, 1080), (0, 0, 1920, 500));
        assert_eq!(rects.len(), 1);
        assert_eq!(area(&rects), 1920 * 580);
        let rects = crate::platform::rects_around((800, 600), (700, 500, 400, 400));
        assert_eq!(area(&rects), 800 * 600 - 100 * 100);
    }

    const BAR: f64 = 520.;

    const DISPLAY: Rect = Rect {
        x: 0.,
        y: 0.,
        width: 1440.,
        height: 900.,
    };

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
    }

    #[test]
    fn controls_sit_twenty_points_under_the_selection_then_above_then_inside() {
        let middle = rect(300., 100., 600., 500.);
        let row = controls_row(DISPLAY, middle, BAR);
        assert_eq!(row.y, middle.bottom() + CONTROLS_GAP as f64);
        assert_eq!(row.height, BAR_HEIGHT as f64);
        assert_eq!(row.x + row.width / 2., middle.x + middle.width / 2.);

        let low = rect(300., 300., 600., 580.);
        let row = controls_row(DISPLAY, low, BAR);
        assert_eq!(row.bottom(), low.y - CONTROLS_GAP as f64);

        let full = rect(0., 0., 1440., 900.);
        let row = controls_row(DISPLAY, full, BAR);
        assert!(row.y > 0. && row.bottom() < 900.);
    }

    #[test]
    fn a_narrow_selection_still_gets_a_full_row_on_the_display() {
        let narrow = rect(1380., 100., 50., 300.);
        let row = controls_row(DISPLAY, narrow, BAR);
        assert_eq!(row.width, BAR);
        assert!(row.right() <= DISPLAY.width - 4.);
        assert!(controls_row(DISPLAY, rect(0., 100., 60., 300.), 260.).x >= 4.);
    }

    #[test]
    fn the_start_pill_follows_the_reference_offsets() {
        let top = controls_top(100., 400., BAR_HEIGHT, 900.);
        assert_eq!(top, 520.);
        assert_eq!(
            controls_top(500., 380., BAR_HEIGHT, 900.),
            500. - CONTROLS_GAP - BAR_HEIGHT
        );
    }

    #[test]
    fn the_preview_hugs_the_right_edge_then_the_left() {
        let (frame, side) = preview_frame(DISPLAY, rect(300., 100., 400., 600.)).unwrap();
        assert_eq!(side, Side::Right);
        assert_eq!(frame.x, 700. + PREVIEW_GAP as f64);
        assert_eq!(frame.width, PREVIEW_WIDTH as f64);
        assert_eq!(frame.bottom(), 700.);

        let (frame, side) = preview_frame(DISPLAY, rect(1000., 100., 400., 600.)).unwrap();
        assert_eq!(side, Side::Left);
        assert_eq!(frame.right(), 1000. - PREVIEW_GAP as f64);

        assert!(preview_frame(DISPLAY, rect(100., 100., 1250., 600.)).is_none());
        let (frame, _) = preview_frame(DISPLAY, rect(500., 400., 400., 40.)).unwrap();
        assert_eq!((frame.y, frame.height), (0., 440.));
        let (frame, _) = preview_frame(DISPLAY, rect(500., 10., 400., 40.)).unwrap();
        assert_eq!(frame.height, PREVIEW_MIN_HEIGHT as f64);
    }

    #[test]
    fn panels_outside_the_selection_never_cover_it() {
        for selection in [
            rect(500., 100., 400., 600.),
            rect(40., 60., 400., 700.),
            rect(300., 300., 600., 560.),
        ] {
            let row = controls_row(DISPLAY, selection, BAR);
            assert!(!overlaps(row, selection), "{selection:?} {row:?}");
            if let Some((preview, _)) = preview_frame(DISPLAY, selection) {
                assert!(!overlaps(preview, selection), "{selection:?} {preview:?}");
            }
        }
    }

    #[test]
    fn the_status_says_the_most_urgent_thing() {
        let capturing = Phase::Capturing;
        let quiet = Snapshot {
            lines: 4000,
            moved: true,
            ..Snapshot::default()
        };
        assert_eq!(status(capturing, Snapshot::default(), false), Status::Quiet);
        assert_eq!(
            status(Phase::Ready, Snapshot::default(), false),
            Status::Quiet
        );
        let outside = Snapshot {
            cursor_outside: true,
            ..quiet
        };
        assert_eq!(status(capturing, outside, true), Status::MoveCursorHere);
        assert_eq!(status(capturing, outside, false), Status::Quiet);
        let large = Snapshot {
            lines: LARGE_LINES,
            ..outside
        };
        assert_eq!(status(capturing, large, true), Status::VeryLarge);
        let fast = Snapshot {
            slow_down: true,
            ..large
        };
        assert_eq!(status(capturing, fast, true), Status::SlowDown);
        let lost = Snapshot {
            slow_down: false,
            lost: true,
            ..fast
        };
        assert_eq!(status(capturing, lost, true), Status::ScrollBack);
        let lost_and_fast = Snapshot {
            slow_down: true,
            ..lost
        };
        assert_eq!(status(capturing, lost_and_fast, true), Status::SlowDown);
        let unmatched = Snapshot {
            moved: false,
            ..lost_and_fast
        };
        assert_eq!(status(capturing, unmatched, false), Status::NoOverlap);
        let full = Snapshot { full: true, ..fast };
        assert_eq!(status(capturing, full, true), Status::Full);
        let failed = Snapshot {
            grab_failed: true,
            ..full
        };
        assert_eq!(status(capturing, failed, true), Status::GrabFailed);
        assert_eq!(Status::Quiet.text(), None);
    }

    #[test]
    fn auto_scroll_is_offered_until_a_manual_scroll() {
        let shown = |phase, auto, used, moved| offers_auto_scroll(phase, auto, used, moved);
        if AUTO_ONLY || !auto_scroll_supported() {
            assert!(!shown(Phase::Capturing, false, false, false));
            return;
        }
        assert!(!shown(Phase::Ready, false, false, false));
        assert!(shown(Phase::Capturing, false, false, false));
        assert!(!shown(Phase::Capturing, false, false, true));
        assert!(shown(Phase::Capturing, true, true, true));
        assert!(shown(Phase::Capturing, false, true, true));
    }

    #[test]
    fn a_full_height_region_keeps_its_height_only_where_panels_stay_out_of_frames() {
        let full = rect(0., 0., 1440., 900.);
        let controls = controls_row(DISPLAY, full, BAR);
        let id = || "1".parse::<DisplayId>().expect("a display id");
        let target = || ScreenCaptureTarget::Display { id: id() };
        let region = || Region {
            display: id(),
            display_bounds: DISPLAY,
            local: full,
            scale: 1.,
        };
        let (kept, _) = keep_controls_out(region(), target(), controls, true);
        assert_eq!(kept.local.height, full.height);
        let (trimmed, _) = keep_controls_out(region(), target(), controls, false);
        assert!(trimmed.local.bottom() < controls.y);
    }

    #[test]
    fn a_full_height_region_ends_above_controls_inside_it() {
        let full = rect(0., 0., 1440., 900.);
        let controls = controls_row(DISPLAY, full, BAR);
        let height = trimmed_height(full, controls).unwrap();
        assert!(full.y + height < controls.y);
        let roomy = rect(300., 100., 600., 500.);
        let below = controls_row(DISPLAY, roomy, BAR);
        assert_eq!(trimmed_height(roomy, below), None);
    }

    #[test]
    fn a_trimmed_region_trims_its_target_in_the_target_pixels() {
        // X11 at 2x: the region is in points, the target in physical pixels.
        let full = rect(0., 0., 1440., 900.);
        let region = Region {
            display: "0".parse().unwrap(),
            display_bounds: DISPLAY,
            local: full,
            scale: 2.,
        };
        let target = ScreenCaptureTarget::Area {
            screen: "0".parse().unwrap(),
            bounds: scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(0., 0.),
                scap_targets::bounds::LogicalSize::new(2880., 1800.),
            ),
        };
        let controls = controls_row(DISPLAY, full, BAR);
        let (region, target) = keep_controls_out(region, target, controls, IN_REGION_PANELS);
        let ScreenCaptureTarget::Area { bounds, .. } = target else {
            panic!("an area stays an area");
        };
        if IN_REGION_PANELS {
            assert_eq!(bounds.size().height(), 1800.);
        } else {
            assert!(region.local.height < 900.);
            assert_eq!(bounds.size().height(), region.local.height * 2.);
            assert_eq!(bounds.size().width(), 2880.);
        }
    }

    #[test]
    fn a_scaled_target_lands_on_the_regions_whole_points() {
        // 2x, an area from odd pixels: the region rounds to whole points and
        // the target follows it, so the backdrop's hole and the grab match.
        let region = Region {
            display: "0".parse().unwrap(),
            display_bounds: DISPLAY,
            local: rect(151., 100., 300., 201.),
            scale: 2.,
        };
        let target = ScreenCaptureTarget::Area {
            screen: "0".parse().unwrap(),
            bounds: scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(301., 200.),
                scap_targets::bounds::LogicalSize::new(600., 401.),
            ),
        };
        let ScreenCaptureTarget::Area { bounds, .. } = region.snapped(target) else {
            panic!("an area stays an area");
        };
        assert_eq!((bounds.position().x(), bounds.position().y()), (302., 200.));
        assert_eq!(
            (bounds.size().width(), bounds.size().height()),
            (600., 402.)
        );
    }

    #[test]
    fn the_fitted_curves_run_from_zero_to_one() {
        for curve in [(0.42, 0., 0.58, 1.), (0.72, 0., 0.38, 0.92)] {
            assert!(ease(0., curve).abs() < 1e-3);
            assert!((ease(1., curve) - 1.).abs() < 1e-3);
            let mut last = 0.;
            for step in 1..=20 {
                let value = ease(step as f32 / 20., curve);
                assert!(value >= last - 1e-4);
                last = value;
            }
        }
        assert!((ease(0.5, (0.42, 0., 0.58, 1.)) - 0.5).abs() < 0.01);
        assert!(ease(0.25, (0.72, 0., 0.38, 0.92)) < 0.1);
    }

    #[test]
    fn only_images_past_the_editor_limit_open_outside_it() {
        let dir = std::env::temp_dir().join(format!("cap-scroll-editor-{}", std::process::id()));
        let small = dir.join("small.cap");
        let tall = dir.join("tall.cap");
        for (bundle, height) in [(&small, EDITOR_MAX_SIDE), (&tall, EDITOR_MAX_SIDE + 1)] {
            std::fs::create_dir_all(bundle).unwrap();
            image::RgbImage::new(2, height)
                .save(bundle.join("original.png"))
                .unwrap();
        }
        assert_eq!(too_large_for_editor(&small), None);
        assert_eq!(too_large_for_editor(&tall), Some(tall.join("original.png")));
        assert_eq!(too_large_for_editor(&dir.join("missing.cap")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_toolbar_does_not_move_when_the_picker_hands_off_to_capture() {
        for (x, y) in [(0., 0.), (-1512., 0.), (200., -982.)] {
            let display = rect(x, y, 1512., 982.);
            let work = rect(x + 45., y + 33., 1467., 879.);
            let area = AreaRect {
                x: 45.,
                y: 33.,
                width: 1467.,
                height: 879.,
            };
            for selection in [
                rect(0., 33., 1512., 949.),
                rect(130., 340., 800., 450.),
                rect(1390., 760., 85., 122.),
            ] {
                let crop = AreaRect {
                    x: selection.x as f32,
                    y: selection.y as f32,
                    width: selection.width as f32,
                    height: selection.height as f32,
                };
                for width in [284., 382., 520.] {
                    let first = bar_frame(crop, area, width);
                    let active = session_bar_frame(display, selection, work, width);
                    assert_eq!(active.x, f64::from(first.x));
                    assert_eq!(active.y, f64::from(first.y));
                    assert_eq!(active.width, f64::from(first.width));
                    assert_eq!(active.height, f64::from(first.height));
                }
            }
        }
    }

    #[test]
    fn a_retina_selection_does_not_flip_the_toolbar_after_rounding() {
        let crop = AreaRect {
            x: 200.5,
            y: 200.5,
            width: 632.5,
            height: 635.5,
        };
        let work = AreaRect {
            x: 0.,
            y: 33.,
            width: 1512.,
            height: 879.,
        };
        let first = bar_frame(crop, work, 420.);
        let active = session_bar_frame(
            rect(0., 0., 1512., 982.),
            rect(201., 201., 633., 636.),
            rect(0., 33., 1512., 879.),
            420.,
        );
        assert_eq!(first.y, 137.);
        assert_eq!(active.y, f64::from(first.y));
        assert_eq!(active.x, f64::from(first.x));
    }

    #[test]
    fn the_start_row_fits_on_the_display() {
        let work = AreaRect {
            x: 52.,
            y: 33.,
            width: 1388.,
            height: 805.,
        };
        for x in [0., 500., 1400.] {
            for width in [40., 100., 900.] {
                let crop = AreaRect {
                    x,
                    y: 100.,
                    width,
                    height: 300.,
                };
                let frame = bar_frame(crop, work, 382.);
                assert_eq!(frame.width, 382.);
                assert!(frame.x >= work.x + 12.);
                assert!(frame.x + frame.width <= work.x + work.width - 12.);
                assert_eq!(frame.y, 420.);
                if x == 500. {
                    assert_eq!(frame.x + frame.width / 2., x + width / 2.);
                }
            }
        }
    }

    #[test]
    fn the_start_button_clears_the_dock_and_menu_on_a_full_chrome_window() {
        let crop = AreaRect {
            x: 0.,
            y: 33.,
            width: 1512.,
            height: 949.,
        };
        let work = AreaRect {
            height: 879.,
            ..crop
        };
        let frame = bar_frame(crop, work, 382.);
        assert_eq!(frame.x + frame.width / 2., 756.);
        assert_eq!(frame.y + frame.height, 880.);
        assert!(frame.height >= 44.);
        let short = AreaRect {
            y: 700.,
            height: 200.,
            ..crop
        };
        assert_eq!(bar_frame(short, work, 382.).y, 636.);
    }

    #[test]
    fn the_status_pill_never_lands_over_a_region_it_cannot_leave_out() {
        let full = rect(0., 0., 1440., 900.);
        let controls = controls_row(DISPLAY, full, BAR);
        let top = status_top(DISPLAY, full, controls, IN_REGION_PANELS);
        assert_eq!(top.is_some(), IN_REGION_PANELS);
        let roomy = rect(300., 200., 600., 400.);
        let controls = controls_row(DISPLAY, roomy, BAR);
        assert_eq!(
            status_top(DISPLAY, roomy, controls, IN_REGION_PANELS),
            Some(200. - (STATUS_GAP + STATUS_HEIGHT) as f64)
        );
        // Tall regions low on the display put the controls above them.
        for selection in [rect(300., 60., 600., 840.), rect(300., 100., 600., 796.)] {
            let controls = controls_row(DISPLAY, selection, BAR);
            let height = STATUS_HEIGHT as f64;
            match status_top(DISPLAY, selection, controls, IN_REGION_PANELS) {
                // Over the region only where frames leave the pill out.
                Some(top) if IN_REGION_PANELS && top == 4. => {}
                Some(top) => {
                    assert!(top + height <= selection.y || top >= selection.bottom());
                    assert!(top + height <= controls.y || top >= controls.bottom());
                }
                None => assert!(!IN_REGION_PANELS),
            }
        }
    }

    #[test]
    fn the_harness_spec_parses() {
        assert_eq!(
            HarnessPlan::parse("10,20,300,400,auto,done=12.5"),
            Some(HarnessPlan {
                area: rect(10., 20., 300., 400.),
                auto: true,
                done_after: Some(12.5),
            })
        );
        assert_eq!(
            HarnessPlan::parse("1,2,3,4").map(|plan| (plan.auto, plan.done_after)),
            Some((false, None))
        );
        assert_eq!(HarnessPlan::parse("1,2,3"), None);
        assert_eq!(HarnessPlan::parse("1,2,3,4,sideways"), None);
    }

    #[test]
    fn auto_scroll_waits_while_the_capture_is_lost() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let moved = Step::Moved {
            shift: 210,
            added: 210,
        };
        let mut auto = AutoScroll::default();
        assert!(auto.may_post());
        auto.posted(at(0));
        auto.see(moved, false, false, at(30));
        // Fully drawn: the next step goes as soon as the content stops.
        auto.see(Step::Still, false, false, at(45));
        assert!(auto.may_post());
        auto.posted(at(45));
        // A blank frame while the browser draws: no more scrolling.
        auto.see(Step::Lost, false, false, at(60));
        assert!(!auto.may_post());
        auto.see(Step::Lost, false, false, at(900));
        assert!(!auto.may_post() && !auto.ended(at(900)));
        auto.see(moved, false, false, at(950));
        auto.see(Step::Still, false, false, at(980));
        assert!(auto.may_post() && !auto.ended(at(980)));
        auto.posted(at(1000));
        auto.see(Step::Lost, false, false, at(1010));
        assert!(!auto.ended(at(2900)));
        auto.see(Step::Lost, false, false, at(3020));
        assert!(auto.ended(at(3020)));
    }

    /// Rows that scrolled in blank are drawn a little later; the next step
    /// waits until they are, and then for that page only.
    #[test]
    fn auto_scroll_waits_for_the_page_to_finish_drawing() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let moved = Step::Moved {
            shift: 210,
            added: 210,
        };
        let mut auto = AutoScroll::default();
        auto.posted(at(0));
        auto.see(moved, false, true, at(20));
        auto.see(Step::Still, false, false, at(40));
        assert!(!auto.may_post());
        auto.see(Step::Still, true, false, at(160));
        auto.see(Step::Still, false, false, at(300));
        assert!(!auto.may_post());
        auto.see(Step::Still, false, false, at(420));
        assert!(auto.may_post());
        // A step that brought in drawn rows goes at once again.
        auto.posted(at(420));
        auto.see(moved, false, false, at(440));
        auto.see(Step::Still, false, false, at(460));
        assert!(auto.may_post());
        // A redraw once the content stops makes it wait as well.
        auto.posted(at(460));
        auto.see(moved, false, false, at(480));
        auto.see(Step::Still, true, false, at(500));
        assert!(!auto.may_post());
        auto.see(Step::Still, false, false, at(760));
        assert!(auto.may_post());
    }

    #[gpui::test]
    fn return_finishes_once(cx: &mut gpui::TestAppContext) {
        let finished = std::rc::Rc::new(std::cell::Cell::new(0));
        let (press, presses) = flume::unbounded();
        let _task = cx.update(|cx| {
            let finished = finished.clone();
            on_first_press(presses, cx, move |_| finished.set(finished.get() + 1))
        });
        cx.run_until_parked();
        assert_eq!(finished.get(), 0);
        press.send(()).unwrap();
        press.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(finished.get(), 1);
    }

    #[gpui::test]
    fn a_capture_that_ends_otherwise_never_finishes_on_return(cx: &mut gpui::TestAppContext) {
        let finished = std::rc::Rc::new(std::cell::Cell::new(false));
        let (press, presses) = flume::unbounded::<()>();
        let _task = cx.update(|cx| {
            let finished = finished.clone();
            on_first_press(presses, cx, move |_| finished.set(true))
        });
        drop(press);
        cx.run_until_parked();
        assert!(!finished.get());
    }

    #[test]
    fn the_picker_choice_is_one_shot() {
        disarm_picker();
        assert!(!picker_armed());
        PICKER_ARMED.store(true, Ordering::Release);
        assert!(picker_armed());
        disarm_picker();
        assert!(!picker_armed());
        // Handing over keeps the picker's look and ends with it, whatever
        // picker is asked for meanwhile.
        HANDING_OFF.store(true, Ordering::Release);
        assert!(picker_armed());
        assert_eq!(picker_dim_progress(), None);
        disarm_picker();
        assert!(picker_armed());
        HANDING_OFF.store(false, Ordering::Release);
        assert!(!picker_armed());
        // Elsewhere the fade holds at nothing until the picker is on screen;
        // macOS fades the window itself.
        if !cfg!(target_os = "macos") {
            *FADE_CLOCK.lock().unwrap() = Some(FadeClock::Waiting(None));
            assert_eq!(picker_dim_progress(), Some(0.));
            picker_placed();
            assert!(matches!(
                *FADE_CLOCK.lock().unwrap(),
                Some(FadeClock::Placed)
            ));
            assert!(picker_dim_progress().is_some_and(|progress| progress < 0.05));
            assert!(matches!(
                *FADE_CLOCK.lock().unwrap(),
                Some(FadeClock::Since(_))
            ));
            *FADE_CLOCK.lock().unwrap() = None;
        }
    }

    #[test]
    fn english_strings() {
        assert_eq!(tr::scrolling_capture::menu(), "Scrolling screenshot");
        assert_eq!(tr::scrolling_capture::start_capture(), "Start");
        assert_eq!(tr::scrolling_capture::slow_down(), "Slow down a little");
        assert_eq!(tr::scrolling_capture::very_large(), "Getting very long");
        assert_eq!(
            tr::scrolling_capture::move_cursor_here(),
            "Move the pointer here, then scroll"
        );
        assert_eq!(tr::scrolling_capture::cancel(), "Cancel");
        assert_eq!(tr::scrolling_capture::done(), "Done");
        assert_eq!(tr::scrolling_capture::auto_scroll(), "Auto-Scroll");
        assert_eq!(
            tr::scrolling_capture::bar_hint(),
            "Scroll inside the selection"
        );
        assert_eq!(
            tr::scrolling_capture::picker_hint(),
            "Click a window or drag to select an area"
        );
    }

    #[test]
    fn picker_hint_shows_only_at_the_dim_step() {
        assert_eq!(
            picker_hint_text(false, false, false),
            Some("Drag over the area to scroll")
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(
            picker_hint_text(false, false, true),
            Some("Click a window or drag to select an area")
        );
        for available in [false, true] {
            assert_eq!(picker_hint_text(true, false, available), None);
            assert_eq!(picker_hint_text(false, true, available), None);
            assert_eq!(picker_hint_text(true, true, available), None);
        }
    }

    /// A fling past the region: lost until the content is back within reach,
    /// whatever the speed meanwhile; one blank frame never shows it.
    #[test]
    fn scroll_back_shows_while_lost_and_clears_once_found_again() {
        let mut prompt = LostPrompt::default();
        let moved = Step::Moved {
            shift: 40,
            added: 40,
        };
        let mut now = Instant::now();
        let mut see = |step| {
            now += LOST_PROMPT_DELAY;
            prompt.see(step, false, now);
            prompt.shown
        };
        assert!(!see(moved));
        assert!(!see(Step::Lost));
        assert!(!see(moved));
        for _ in 0..CALM_FRAMES - 1 {
            assert!(!see(Step::Lost));
        }
        assert!(see(Step::Lost));
        for _ in 0..30 {
            assert!(see(Step::Lost));
        }
        for _ in 0..CALM_FRAMES - 1 {
            assert!(see(Step::Still));
        }
        assert!(!see(moved));
    }

    #[test]
    fn a_fast_burst_of_missed_frames_does_not_flash_a_warning() {
        let mut prompt = LostPrompt::default();
        let start = Instant::now();
        for frame in 0..5 {
            prompt.see(Step::Lost, true, start + UI_TICK * frame);
            assert!(!prompt.shown);
        }
        prompt.see(Step::Still, false, start + LOST_PROMPT_DELAY);
        assert!(!prompt.shown);
        let next = start + Duration::from_secs(1);
        prompt.see(Step::Lost, true, next);
        prompt.see(Step::Lost, true, next + FRAME_INTERVAL);
        assert!(!prompt.shown);
        prompt.see(Step::Lost, true, next + LOST_PROMPT_DELAY);
        assert!(prompt.shown);
    }

    #[test]
    fn repeated_misses_do_not_restart_the_speed_warning() {
        let start = Instant::now();
        let mut prompt = LostPrompt::default();
        for frame in 0..=5 {
            prompt.see(Step::Lost, true, start + UI_TICK * frame);
        }
        let shown = start + LOST_PROMPT_DELAY;
        assert!(prompt.shown && prompt.slow_down(shown));
        for frame in 1..=60 {
            prompt.see(Step::Lost, true, shown + UI_TICK * frame);
        }
        let later = shown + UI_TICK * 60;
        assert!(prompt.shown && !prompt.slow_down(later));
        prompt.see(
            Step::Moved {
                shift: 20,
                added: 20,
            },
            false,
            later,
        );
        assert!(!prompt.shown && !prompt.slow_down(later));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn capture_grabs_at_most_one_frame_ahead_and_drains_it_on_stop() {
        let stop = AtomicBool::new(false);
        let count = std::sync::atomic::AtomicUsize::new(0);
        let (grabbed, ready) = std::sync::mpsc::channel();
        let frames = std::iter::from_fn(|| {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            let next = count.fetch_add(1, Ordering::AcqRel);
            if next == 1 {
                grabbed.send(()).unwrap();
            }
            Some(next)
        });
        let mut received = Vec::new();
        process_while_grabbing(frames, |frame| {
            received.push(frame);
            if frame == 0 {
                ready.recv_timeout(Duration::from_secs(2)).unwrap();
                stop.store(true, Ordering::Release);
                assert_eq!(count.load(Ordering::Acquire), 2);
            }
        });
        assert_eq!(received, [0, 1]);
    }

    #[test]
    fn the_height_counter_groups_digits() {
        assert_eq!(group_digits(7), "7");
        assert_eq!(group_digits(3240), "3,240");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }

    #[test]
    fn the_preview_panel_makes_room_for_the_counter() {
        let frame = rect(710., 100., 300., 600.);
        assert_eq!(
            preview_window(frame, true).height,
            600. + COUNTER_ROW as f64
        );
        assert_eq!(preview_window(frame, false), frame);
    }

    #[test]
    fn a_region_contains_its_own_points_only() {
        let r = rect(10., 20., 30., 40.);
        assert!(r.contains(10., 20.));
        assert!(r.contains(39.9, 59.9));
        assert!(!r.contains(40., 30.));
        assert!(!r.contains(5., 30.));
    }
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod automatic {
    use super::*;

    fn page(offset: u32) -> Frame {
        let mut rgba = Vec::new();
        for y in offset..offset + 192 {
            for x in 0..64 {
                rgba.extend_from_slice(&[
                    (y * 31 + x * 17) as u8,
                    (y * 13 + x * y) as u8,
                    (y * 3 + x * 29) as u8,
                    255,
                ]);
            }
        }
        Frame::new(64, 192, rgba).unwrap()
    }

    fn padded(frame: &Frame) -> AutoFrame {
        let stride = frame.width as usize * 4 + 12;
        let mut bytes = Vec::new();
        for row in frame.rgba.chunks_exact(frame.width as usize * 4) {
            for pixel in row.as_chunks::<4>().0 {
                bytes.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 17]);
            }
            bytes.extend_from_slice(&[99; 12]);
        }
        bytes.truncate(bytes.len() - 12);
        AutoFrame::bgra(
            core_foundation::data::CFData::from_buffer(&bytes),
            frame.width,
            frame.height,
            stride,
        )
        .unwrap()
    }

    #[test]
    fn samples_and_stitches_padded_bgra_like_opaque_rgba() {
        let mut capture = TestCapture::new();
        let frame = page(36);
        assert_eq!(
            AutoCapture::sample(&padded(&frame)),
            AutoCapture::sample(&AutoFrame::Ready(frame.clone()))
        );
        for ms in [140, 230, 260] {
            let now = capture.start + Duration::from_millis(ms);
            let action = capture.auto.see(padded(&frame), now, &mut capture.stitcher);
            assert_eq!(
                action,
                if ms == 260 {
                    AutoAction::Post(36)
                } else {
                    AutoAction::Wait
                }
            );
        }
        capture.check_image(36);
    }

    #[test]
    fn rejects_invalid_bgra_before_sampling() {
        let data = || core_foundation::data::CFData::from_buffer(&[0; 19]);
        assert!(AutoFrame::bgra(data(), 2, 2, 12).is_none());
        assert!(AutoFrame::bgra(data(), 2, 2, 7).is_none());
        assert!(AutoFrame::bgra(data(), 2, 0, 8).is_none());
        assert!(AutoFrame::bgra(data(), 0, 1, 0).is_none());
        assert!(AutoFrame::bgra(data(), 2, 2, usize::MAX).is_none());
    }

    struct TestCapture {
        start: Instant,
        auto: AutoCapture,
        stitcher: AnyDirection,
    }

    impl TestCapture {
        fn new() -> Self {
            let mut capture = Self {
                start: Instant::now(),
                auto: AutoCapture::new(192.),
                stitcher: AnyDirection::vertical(1_000_000),
            };
            capture.step(0, 0);
            capture
        }

        fn see(&mut self, ms: u64, frame: Frame) -> AutoAction {
            let now = self.start + Duration::from_millis(ms);
            self.auto
                .see(AutoFrame::Ready(frame), now, &mut self.stitcher)
        }

        fn step(&mut self, ms: u64, offset: u32) {
            assert_eq!(self.see(ms, page(offset)), AutoAction::Wait);
            assert_eq!(self.see(ms + 90, page(offset)), AutoAction::Wait);
            assert_eq!(self.see(ms + 120, page(offset)), AutoAction::Post(36));
            self.auto
                .posted(self.start + Duration::from_millis(ms + 120));
        }

        fn check_image(self, shift: u32) {
            let image = self.stitcher.finish().unwrap();
            assert_eq!((image.width, image.height), (64, 192 + shift));
            let mut expected = page(0).rgba;
            expected.extend_from_slice(&page(shift).rgba[(192 - shift as usize) * 64 * 4..]);
            assert!(
                image
                    .rgb
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(expected.as_chunks::<4>().0)
                    .all(|(a, b)| a == &b[..3])
            );
        }
    }

    #[test]
    fn stop_keeps_only_finished_steps_even_during_smooth_scrolling() {
        let mut capture = TestCapture::new();
        for (ms, shift) in [(140, 5), (175, 5), (225, 13), (290, 21), (350, 21)] {
            assert_eq!(capture.see(ms, page(shift)), AutoAction::Wait);
        }
        capture.step(380, 36);
        assert_eq!(capture.see(510, page(48)), AutoAction::Wait);
        assert_eq!(capture.see(585, page(54)), AutoAction::Wait);
        capture.check_image(36);
    }

    #[test]
    fn waits_for_delayed_draw_and_uses_the_painted_rows() {
        let mut capture = TestCapture::new();
        for ms in [150, 320, 600, 830] {
            assert_eq!(capture.see(ms, page(0)), AutoAction::Wait);
        }
        for ms in [880, 980, 1060, 1190] {
            let mut blank = page(36);
            for row in blank.rgba[156 * 64 * 4..].as_chunks_mut::<{ 64 * 4 }>().0 {
                row[12 * 4..52 * 4].fill(255);
            }
            assert_eq!(capture.see(ms, blank), AutoAction::Wait);
        }
        capture.step(1230, 36);
        capture.check_image(36);
    }

    #[test]
    fn a_stationary_page_is_the_bottom_only_after_progress() {
        for moved in [false, true] {
            let mut capture = TestCapture::new();
            let (posted, shift, end) = if moved {
                capture.step(140, 20);
                (260, 20, AutoEnd::Bottom)
            } else {
                (120, 0, AutoEnd::NoMovement)
            };
            for ms in [15, 100, 150, 800, 1099] {
                assert_eq!(capture.see(posted + ms, page(shift)), AutoAction::Wait);
            }
            assert_eq!(
                capture.see(posted + 1100, page(shift)),
                AutoAction::End(end)
            );
            capture.check_image(shift);
        }
    }

    #[test]
    fn a_lost_step_never_posts_again_or_trims_good_rows() {
        let mut capture = TestCapture::new();
        capture.step(130, 36);
        for ms in [280, 370, 420, 750, 1050, 1790, 2220, 2980, 3240] {
            assert_eq!(capture.see(ms, page(132)), AutoAction::Wait);
        }
        assert!(capture.auto.lost);
        assert_eq!(capture.see(3250, page(132)), AutoAction::End(AutoEnd::Lost));
        capture.check_image(36);
    }

    #[test]
    fn small_animations_are_ignored_but_constant_motion_times_out() {
        let mut capture = TestCapture::new();
        for ms in [150, 240, 270] {
            let mut frame = page(36);
            frame.rgba[80 * 64 * 4..81 * 64 * 4].fill(ms as u8);
            let action = capture.see(ms, frame);
            assert_eq!(
                action,
                if ms == 270 {
                    AutoAction::Post(36)
                } else {
                    AutoAction::Wait
                }
            );
        }
        capture
            .auto
            .posted(capture.start + Duration::from_millis(270));
        for k in 1..30 {
            assert_eq!(
                capture.see(270 + k * 100, page(36 + k as u32)),
                AutoAction::Wait
            );
        }
        assert_eq!(capture.see(3270, page(66)), AutoAction::End(AutoEnd::Lost));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod automatic_bar_tests {
    use super::*;

    #[test]
    fn the_mac_picker_starts_and_stops_without_a_manual_mode() {
        assert_eq!(start_label(), "Start Auto-Scroll");
        for moved in [false, true] {
            for auto in [false, true] {
                for used in [false, true] {
                    assert!(!offers_auto_scroll(Phase::Capturing, auto, used, moved));
                }
            }
            assert_eq!(
                auto_labels(Phase::Capturing, None, moved),
                ("Scrolling automatically", "Stop")
            );
        }
        assert_eq!(
            auto_labels(Phase::Capturing, Some(AutoEnd::Bottom), true),
            ("End of page", "Done")
        );
        assert_eq!(
            auto_labels(Phase::Capturing, Some(AutoEnd::Lost), true),
            ("Stopped at last match", "Save captured part")
        );
        assert_eq!(
            auto_labels(Phase::Capturing, Some(AutoEnd::NoMovement), false),
            ("Nothing scrolled", "Save single frame")
        );
    }

    #[test]
    fn saving_preview_is_bounded_and_centered_with_bgra_pixels() {
        let tall =
            image::RgbImage::from_fn(2, 10000, |x, y| image::Rgb([x as u8, (y % 256) as u8, 99]));
        let preview = card_preview(&tall, 2, 2);
        assert_eq!(
            preview.as_bytes(0).unwrap(),
            &[
                99, 135, 0, 255, 99, 135, 1, 255, 99, 136, 0, 255, 99, 136, 1, 255
            ]
        );
        let narrow = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 5]));
        assert_eq!(
            card_preview(&narrow, 700, 500).as_bytes(0).unwrap().len(),
            700 * 500 * 4
        );
    }

    #[test]
    fn a_failed_grab_offers_close_only_when_there_is_no_frame_to_save() {
        let empty = Snapshot::default();
        assert!(!ended_empty(None, empty));
        for end in [AutoEnd::PostFailed, AutoEnd::GrabFailed] {
            assert!(ended_empty(Some(end), empty));
            assert!(!ended_empty(
                Some(end),
                Snapshot {
                    lines: 720,
                    ..empty
                },
            ));
        }
        assert_eq!(
            auto_labels(Phase::Capturing, Some(AutoEnd::Full), true),
            ("Maximum size reached", "Done")
        );
    }

    #[test]
    fn the_same_action_slot_covers_every_auto_capture_result() {
        for end in [
            AutoEnd::Bottom,
            AutoEnd::NoMovement,
            AutoEnd::Lost,
            AutoEnd::Full,
            AutoEnd::GrabFailed,
            AutoEnd::PostFailed,
        ] {
            for moved in [true, false] {
                let (hint, label) = auto_labels(Phase::Capturing, Some(end), moved);
                assert!(!hint.contains("Click Done"));
                if !moved {
                    assert_eq!(label, "Save single frame");
                } else if matches!(end, AutoEnd::Bottom | AutoEnd::Full) {
                    assert_eq!(label, "Done");
                } else {
                    assert_eq!(label, "Save captured part");
                }
            }
        }
    }

    #[test]
    fn the_window_click_selects_its_pane_and_drag_uses_the_center() {
        let region = Region {
            display: "1".parse().unwrap(),
            display_bounds: Rect {
                x: -1512.,
                y: 240.,
                width: 1512.,
                height: 982.,
            },
            local: Rect {
                x: 300.,
                y: 100.,
                width: 900.,
                height: 600.,
            },
            scale: 1.,
        };
        let pick = ScrollPick {
            display: region.display.clone(),
            point: (980., 375.),
            window: 123,
        };
        assert_eq!(scroll_anchor(&region, None), ((-762., 640.), None));
        assert_eq!(
            scroll_anchor(&region, Some(pick.clone())),
            ((-532., 615.), Some(123))
        );
        let mut other = pick.clone();
        other.display = "2".parse().unwrap();
        assert_eq!(
            scroll_anchor(&region, Some(other)),
            scroll_anchor(&region, None)
        );
        let mut outside = pick.clone();
        outside.point.0 = 1250.;
        assert_eq!(
            scroll_anchor(&region, Some(outside)),
            scroll_anchor(&region, None)
        );
        let mut title = pick;
        title.point.1 = 114.;
        assert_eq!(
            scroll_anchor(&region, Some(title)),
            ((-532., 640.), Some(123))
        );
    }
}
