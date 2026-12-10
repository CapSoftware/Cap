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
    prelude::FluentBuilder as _, px, size, svg,
};
use scap_targets::DisplayId;

use crate::{
    app_windows,
    i18n::tr,
    main_window::TargetType,
    platform,
    scroll_stitch::{AnyDirection, Frame, Step},
    theme::LocaleFont as _,
};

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
/// Done leaves everything on screen this long, then clears it in one frame,
/// as the reference does (about 160 ms after the mouse-up).
const DONE_HOLD: Duration = Duration::from_millis(95);
const FIRST_GRAB_WAIT: Duration = Duration::from_millis(500);
const FAILED_GRABS_SHOWN: u32 = 30;

const BAR_HEIGHT: f32 = 44.;
const BAR_PADDING: f32 = 6.;
const BAR_GAP: f32 = 2.;
const BAR_BUTTON_HEIGHT: f32 = 28.;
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
    cfg!(any(target_os = "macos", target_os = "windows", target_os = "linux"))
}

/// Auto-scroll posts wheel events: CGEvent on macOS, XTest on X11, and on
/// Wayland the RemoteDesktop portal, which GNOME and KDE offer and wlroots
/// desktops do not.
fn auto_scroll_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        !cap_recording::screenshot::uses_wayland_portal()
            || crate::wayland_remote_desktop::pointer_offered()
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
    FROM_LINK.store(false, Ordering::Release);
    begin_in(target, Phase::Capturing, cx);
}

pub fn begin_for_link(target: ScreenCaptureTarget, start_now: bool, cx: &mut App) {
    if !supported() {
        tracing::info!("scrolling capture is not available on this platform");
        return;
    }
    let phase = if start_now {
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
                None,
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
    mac::grab_below(region.global(), u32::try_from(number).ok()?, &excluded)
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
const START_PILL: (f32, f32) = (131., 32.);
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

pub(crate) fn picker_hint_text(has_crop: bool, interacting: bool) -> Option<&'static str> {
    if has_crop || interacting {
        return None;
    }
    Some(tr::scrolling_capture::picker_hint())
}

pub(crate) fn picker_hint(
    display: (f32, f32),
    usable_bottom: f32,
    text: &'static str,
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
        .child(pill(text, false).whitespace_nowrap())
        .into_any_element()
}

pub(crate) fn picker_controls(
    crop: (f32, f32, f32, f32),
    display: (f32, f32),
    on_start: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (x, y, width, height) = crop;
    if width < MIN_SIDE as f32 || height < MIN_SIDE as f32 {
        return div().into_any_element();
    }
    let (left, row_width) = start_row(x, width, display.0);
    let top = controls_top(y, height, START_PILL.1, display.1);
    // The picker draws a new area on any mouse-down that reaches it.
    let keep_press = |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(row_width))
        .h(px(START_PILL.1))
        .flex()
        .items_center()
        .justify_center()
        .child(
            bar_button(
                "scrolling-capture-start",
                "icons/arrow-down.svg",
                tr::scrolling_capture::start_capture(),
            )
            .on_mouse_down(gpui::MouseButton::Left, keep_press)
            .on_click(on_start),
        )
        .into_any_element()
}

/// The row Start sits in: as wide as the area, never narrower than Start,
/// and kept on the display.
fn start_row(x: f32, width: f32, display_width: f32) -> (f32, f32) {
    let least = START_PILL.0 + 16.;
    let row = width.max(least).min(display_width - 8.);
    let left = (x + (width - row) / 2.).clamp(4., (display_width - row - 4.).max(4.));
    (left, row)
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
        let scale = if scale.is_finite() && scale > 0. { scale } else { 1. };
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

/// "Scroll back up a little" while the capture cannot find its place: shown
/// after a few frames in a row are lost, so one blank frame from a browser
/// drawing late never flashes it, and gone once a few in a row are placed
/// again, whatever the speed.
#[derive(Default)]
struct LostPrompt {
    lost: u32,
    placed: u32,
    shown: bool,
}

impl LostPrompt {
    fn see(&mut self, step: Step) -> bool {
        if step == Step::Lost {
            self.lost = self.lost.saturating_add(1);
            self.placed = 0;
            if self.lost >= CALM_FRAMES {
                self.shown = true;
            }
        } else {
            self.placed = self.placed.saturating_add(1);
            self.lost = 0;
            if self.placed >= CALM_FRAMES {
                self.shown = false;
            }
        }
        self.shown
    }
}

#[derive(Default)]
struct Report {
    preview: Option<(u32, u32, Vec<u8>)>,
    preview_generation: u64,
    lines: usize,
    moved: bool,
    lost_at: Option<Instant>,
    lost: bool,
    full: bool,
    cursor_outside: bool,
    auto_ended: bool,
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

/// Where the pointer is on Wayland, which tells no client: inside the region
/// once it has left Cap's backdrop across the region's edge, outside while it
/// is over any of Cap's panels or left anywhere else (another display).
#[cfg(target_os = "linux")]
static WAYLAND_POINTER_INSIDE: AtomicBool = AtomicBool::new(false);
/// How far from the region's edge the pointer may last be seen on the dim and
/// still count as having gone into the region.
#[cfg(target_os = "linux")]
const REGION_EDGE: f64 = 32.;

#[cfg(target_os = "linux")]
fn entered_region(region: Rect, (x, y): (f64, f64)) -> bool {
    x >= region.x - REGION_EDGE
        && x <= region.right() + REGION_EDGE
        && y >= region.y - REGION_EDGE
        && y <= region.bottom() + REGION_EDGE
}

/// What Auto-Scroll's own clicks move the page by, to tell them from the
/// person's scrolling, which Wayland shows Cap only as the frames. A move
/// before the first click, against the clicks' direction, or past twice what
/// the first click moved (plus slack) is someone else's. Animated content in
/// the region looks the same, so it stops Auto-Scroll early: the safe failure.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct OwnScrolls {
    posts: u32,
    direction: i32,
    per_post: i32,
    since_post: i32,
}

#[cfg(target_os = "linux")]
const OWN_SCROLL_SLACK: i32 = 24;

#[cfg(target_os = "linux")]
impl OwnScrolls {
    fn posted(&mut self) {
        if self.posts > 0 && self.per_post == 0 && self.since_post != 0 {
            self.per_post = self.since_post.abs();
        }
        self.posts += 1;
        self.since_post = 0;
    }

    fn foreign(&mut self, step: Step) -> bool {
        let Step::Moved { shift, .. } = step else {
            return false;
        };
        if shift == 0 {
            return false;
        }
        if self.posts == 0 {
            return true;
        }
        if self.direction == 0 {
            self.direction = shift.signum();
        } else if shift.signum() != self.direction {
            return true;
        }
        self.since_post += shift;
        self.per_post > 0 && self.since_post.abs() > self.per_post * 2 + OWN_SCROLL_SLACK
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
    let max_bytes = std::env::var("CAP_GPUI_SCROLL_MAX_BYTES")
        .ok()
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or(MAX_BYTES);
    let mut stitcher = AnyDirection::new(max_bytes);
    // `CAP_GPUI_SCROLL_TRACE=<file>`: every frame's step, and for a lost frame
    // the numbers the match decided on.
    let mut trace = std::env::var_os("CAP_GPUI_SCROLL_TRACE")
        .and_then(|path| std::fs::File::create(path).ok())
        .map(std::io::BufWriter::new);
    if trace.is_some() {
        stitcher.trace();
    }
    let mut timings = Timings::default();
    let mut auto = AutoScroll::default();
    #[cfg(target_os = "linux")]
    let wayland = cap_recording::screenshot::uses_wayland_portal();
    #[cfg(target_os = "linux")]
    let mut own = OwnScrolls::default();
    let mut last_preview: Option<Instant> = None;
    let mut preview_dirty = false;
    let global = region.global();
    let scroll_step = (region.local.height * 0.3).clamp(40., 300.) as i32;

    let mut failed_grabs = 0u32;
    let mut calm_frames = 0u32;
    let mut lost_prompt = LostPrompt::default();
    let mut waited = false;
    timings.started = Some(Instant::now());
    while !shared.stop.load(Ordering::Acquire) {
        if first.is_none() && !waited {
            wait_for_backdrop(&shared);
            waited = true;
        }
        let tick = Instant::now();
        let frame = first.take().or_else(|| {
            let below = shared.below_window.load(Ordering::Acquire);
            let panels = shared
                .panels
                .lock()
                .map(|panels| panels.clone())
                .unwrap_or_default();
            grabber.grab(&region, &target, below, &panels)
        });
        let grabbed = tick.elapsed();
        let Some(frame) = frame else {
            failed_grabs = failed_grabs.saturating_add(1);
            if failed_grabs == FAILED_GRABS_SHOWN {
                tracing::warn!("scrolling capture cannot grab the region");
                if let Ok(mut report) = shared.report.lock() {
                    report.grab_failed = true;
                }
            }
            std::thread::sleep(FRAME_INTERVAL);
            continue;
        };
        failed_grabs = 0;
        let step = stitcher.push(frame);
        let stitched = tick.elapsed().saturating_sub(grabbed);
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
            // Wayland shows Cap no input inside the region: the person's own
            // scrolling shows only as the page moving more than Cap's clicks.
            #[cfg(target_os = "linux")]
            let someone_scrolled = wayland && own.foreign(step);
            #[cfg(not(target_os = "linux"))]
            let someone_scrolled = false;
            if someone_scrolled {
                tracing::info!("auto-scroll stopped: the page moved more than it scrolled it");
            }
            if someone_scrolled || auto.ended(now) || stitcher.is_full() {
                shared.auto.store(false, Ordering::Release);
                auto = AutoScroll::default();
                #[cfg(target_os = "linux")]
                {
                    own = OwnScrolls::default();
                }
                auto_ended = true;
            } else if auto.may_post() && !cursor_outside {
                let center = (global.x + global.width / 2., global.y + global.height / 2.);
                if post_scroll(center, scroll_step) {
                    auto.posted(now);
                    #[cfg(target_os = "linux")]
                    own.posted();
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
            // "Slow down a little" holds while frames come too fast to follow,
            // and goes once a few in a row can be followed again, even while
            // the capture still waits for the content to come back.
            if step == Step::Lost && stitcher.too_fast() {
                calm_frames = 0;
                report.lost_at = Some(Instant::now());
            } else {
                calm_frames = calm_frames.saturating_add(1);
                if calm_frames >= CALM_FRAMES {
                    report.lost_at = None;
                }
            }
            report.lost = lost_prompt.see(step);
            report.full = stitcher.is_full();
            report.cursor_outside = cursor_outside;
            report.auto_ended |= auto_ended;
            report.grab_failed = false;
            if step == Step::Lost {
                report.pointer =
                    cursor_position().map(|(x, y)| (x / region.scale, y / region.scale));
            }
        }

        if let Some(rest) = FRAME_INTERVAL.checked_sub(tick.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let summary = timings.summary();
    tracing::info!(
        lines = stitcher.length(),
        axis = ?stitcher.axis(),
        "scrolling capture stopped: {summary}"
    );
    if let Ok(path) = std::env::var("CAP_GPUI_SCROLL_STATS") {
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
            for pixel in bytes.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            return Frame::new(width, height, bytes);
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
        #[cfg(target_os = "linux")]
        if cap_recording::screenshot::uses_wayland_portal() {
            return !WAYLAND_POINTER_INSIDE.load(Ordering::Acquire);
        }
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
        // XTest and the portal's wheel clicks land where the pointer is, which
        // the loop has checked is inside the region.
        let _ = at;
        if cap_recording::screenshot::uses_wayland_portal() {
            let (_, clicks) = x11::clicks_for(points);
            return crate::wayland_remote_desktop::scroll(if points >= 0 {
                clicks
            } else {
                -clicks
            });
        }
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
            .inspect_err(|error| tracing::debug!(%error, "scrolling capture could not post a scroll"))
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

    use super::Rect;
    use crate::scroll_stitch::Frame;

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
    pub(super) fn grab(display: &DisplayId, local: Rect) -> Option<Frame> {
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
    pub(super) fn grab_below(global: Rect, window: u32, panels: &[u32]) -> Option<Frame> {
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

    unsafe fn copy_bgra(image: CGImageRef) -> Option<Frame> {
        let (width, height, stride, bits) = unsafe {
            (
                CGImageGetWidth(image),
                CGImageGetHeight(image),
                CGImageGetBytesPerRow(image),
                CGImageGetBitsPerPixel(image),
            )
        };
        if bits != 32 || width == 0 || height == 0 || stride < width * 4 {
            return None;
        }
        let data = unsafe { CGDataProviderCopyData(CGImageGetDataProvider(image)) };
        if data.is_null() {
            return None;
        }
        let data = unsafe { CFData::wrap_under_create_rule(data) };
        let bytes = data.bytes();
        if bytes.len() < stride * (height - 1) + width * 4 {
            return None;
        }
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in bytes.chunks(stride).take(height) {
            for pixel in row[..width * 4].chunks_exact(4) {
                rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        Frame::new(width as u32, height as u32, rgba)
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
    ScrollBack,
    VeryLarge,
    MoveCursorHere,
    #[cfg(target_os = "linux")]
    AutoScrollDeclined,
    Quiet,
}

impl Status {
    fn text(self) -> Option<&'static str> {
        Some(match self {
            Self::GrabFailed => tr::scrolling_capture::grab_failed(),
            Self::Full => tr::scrolling_capture::full(),
            Self::SlowDown => tr::scrolling_capture::slow_down(),
            Self::ScrollBack => tr::scrolling_capture::scroll_back(),
            Self::VeryLarge => tr::scrolling_capture::very_large(),
            Self::MoveCursorHere => tr::scrolling_capture::move_cursor_here(),
            #[cfg(target_os = "linux")]
            Self::AutoScrollDeclined => tr::scrolling_capture::auto_scroll_declined(),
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
    auto_scroll_supported() && phase != Phase::Ready && (auto || auto_used || !moved)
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
    #[cfg(target_os = "linux")]
    wayland_auto: WaylandAuto,
    _tick: Task<()>,
}

/// Wayland Auto-Scroll: one portal session per press (see
/// `wayland_remote_desktop`).
#[cfg(target_os = "linux")]
#[derive(Default)]
struct WaylandAuto {
    /// Waiting for the person's answer in the desktop's dialog.
    asking: bool,
    /// The bar the press came from: the dialog's parent.
    parent: Option<wayland_client::protocol::wl_surface::WlSurface>,
    /// The pointer has been inside the region since Auto-Scroll started, so
    /// reaching Cap's panels again means the person took over.
    reached_region: bool,
    declined_at: Option<Instant>,
}

/// How long "Auto-Scroll wasn't allowed" stays up.
#[cfg(target_os = "linux")]
const DECLINED_SHOWN: Duration = Duration::from_secs(4);

impl ScrollSession {
    fn status(&self) -> Status {
        let status = status(self.phase, self.snapshot, self.auto);
        #[cfg(target_os = "linux")]
        if status == Status::Quiet
            && self
                .wayland_auto
                .declined_at
                .is_some_and(|declined| declined.elapsed() < DECLINED_SHOWN)
        {
            return Status::AutoScrollDeclined;
        }
        status
    }

    fn start_capture(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Ready {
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
        let worker = std::thread::Builder::new()
            .name("scrolling-capture".into())
            .spawn(move || run_capture(region, target, shared, grabber, preview_pixels, first));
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
                slow_down: report
                    .lost_at
                    .is_some_and(|lost| lost.elapsed() < SLOW_DOWN_HOLD),
                lost: report.lost,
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
        #[cfg(target_os = "linux")]
        if cap_recording::screenshot::uses_wayland_portal() {
            changed |= self.declined_shown_ended();
            changed |= self.track_wayland_pointer(cx);
            if !self.auto
                && !self.wayland_auto.asking
                && crate::wayland_remote_desktop::active()
            {
                crate::wayland_remote_desktop::end();
            }
        }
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
        if !auto_scroll_supported() || self.phase != Phase::Capturing {
            return;
        }
        #[cfg(target_os = "linux")]
        if cap_recording::screenshot::uses_wayland_portal() {
            self.toggle_wayland_auto(cx);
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

#[cfg(target_os = "linux")]
impl ScrollSession {
    /// Each press asks the desktop again (nothing is kept); Auto-Scroll runs
    /// once it allows. A second press stops it and closes the session.
    fn toggle_wayland_auto(&mut self, cx: &mut Context<Self>) {
        if self.auto {
            self.stop_wayland_auto("stopped");
            cx.notify();
            return;
        }
        if self.wayland_auto.asking {
            return;
        }
        self.wayland_auto.asking = true;
        self.wayland_auto.declined_at = None;
        let answer = crate::wayland_remote_desktop::begin(
            &gpui_tokio::Tokio::handle(cx),
            self.wayland_auto.parent.take(),
        );
        cx.spawn(async move |this, cx| {
            let allowed = answer.recv_async().await.unwrap_or(false);
            this.update(cx, |session, cx| {
                session.wayland_auto.asking = false;
                if allowed && session.phase == Phase::Capturing {
                    tracing::info!("scrolling capture: Auto-Scroll on");
                    session.auto = true;
                    session.auto_used = true;
                    session.wayland_auto.reached_region = false;
                    session.shared.auto.store(true, Ordering::Release);
                } else {
                    crate::wayland_remote_desktop::end();
                    if !allowed {
                        session.wayland_auto.declined_at = Some(Instant::now());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stop_wayland_auto(&mut self, why: &str) {
        if !self.auto {
            return;
        }
        tracing::info!("scrolling capture: Auto-Scroll {why}");
        self.auto = false;
        self.shared.auto.store(false, Ordering::Release);
        crate::wayland_remote_desktop::end();
    }

    /// Inside the region once the pointer has left the backdrop near the
    /// region and is over none of Cap's windows. Reaching Cap's windows
    /// again after that is the person taking over: Auto-Scroll stops.
    fn track_wayland_pointer(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(windows) = cx
            .try_global::<SessionWindows>()
            .map(|current| current.windows.clone())
        else {
            return false;
        };
        let region = self.region.local;
        // Over the bar, or over the dim away from the region. A desktop can
        // report the backdrop hovered at a point inside the region (before
        // its input region applies); that is not the person leaving it.
        let mut over_cap = false;
        let mut left_at = None;
        for handle in windows {
            let backdrop = handle.downcast::<Backdrop>().is_some();
            if let Ok((hovered, at)) = handle.update(cx, |_, window, _| {
                let at = window.mouse_position();
                (window.is_window_hovered(), (f64::from(at.x), f64::from(at.y)))
            }) {
                over_cap |= hovered && (!backdrop || !region.contains(at.0, at.1));
                if backdrop {
                    left_at = Some(at);
                }
            }
        }
        let inside = !over_cap && left_at.is_some_and(|at| entered_region(region, at));
        WAYLAND_POINTER_INSIDE.store(inside, Ordering::Release);
        if !self.auto {
            return false;
        }
        if inside {
            self.wayland_auto.reached_region = true;
        } else if over_cap && self.wayland_auto.reached_region {
            self.stop_wayland_auto("stopped: the pointer left the region");
            return true;
        }
        false
    }

    fn declined_shown_ended(&mut self) -> bool {
        if self
            .wayland_auto
            .declined_at
            .is_some_and(|declined| declined.elapsed() >= DECLINED_SHOWN)
        {
            self.wayland_auto.declined_at = None;
            return true;
        }
        false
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
    let controls = controls_row(display, selection, bar_width(cx) as f64);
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
            preview: None,
            preview_generation: 0,
            preview_box,
            status_top,
            pointer: None,
            panels_in_region: panels_excluded,
            counter_below,
            finish_on_return: None,
            holds_bar: false,
            #[cfg(target_os = "linux")]
            wayland_auto: WaylandAuto::default(),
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
            open_wayland_panel(frame, &region.display, parent, false, cx, preview)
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
        move |_: &mut Window, cx: &mut Context<Bar>| Bar::new(session, cx)
    };
    #[cfg(target_os = "linux")]
    let bar = if wayland {
        open_wayland_panel(controls, &region.display, parent, true, cx, bar)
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
                let (trimmed, trimmed_target) =
                    keep_controls_out(chosen_region.clone(), chosen_target.clone(), controls, false);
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
    #[cfg(target_os = "linux")]
    if wayland {
        crate::wayland_remote_desktop::probe(&gpui_tokio::Tokio::handle(cx));
    }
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
    place_native_panel(handle, frame, takes_mouse, clear_while_handing_off, level, cx)
}

/// The dim around `hole` in a backdrop that fills `display`, as the rects
/// that take the pointer (display-local points).
#[cfg(target_os = "linux")]
fn around(display: Rect, hole: Rect) -> Vec<gpui::Bounds<gpui::Pixels>> {
    [
        (0., 0., display.width, hole.y),
        (0., hole.bottom(), display.width, display.height - hole.bottom()),
        (0., hole.y, hole.x, hole.height),
        (hole.right(), hole.y, display.width - hole.right(), hole.height),
    ]
    .into_iter()
    .filter(|(_, _, width, height)| *width > 0. && *height > 0.)
    .map(|(x, y, width, height)| gpui::Bounds {
        origin: point(px(x as f32), px(y as f32)),
        size: size(px(width as f32), px(height as f32)),
    })
    .collect()
}

/// Wayland places no window where an app asks: the backdrop (no `parent`)
/// fills its display's output, and the other panels are popups anchored to
/// it at `frame` (display-local points).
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
    let (kind, bounds) = match parent {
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
            .update(cx, |_, window, _| crate::linux_input::set_click_through(window, true))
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
    #[cfg(target_os = "linux")]
    {
        crate::wayland_remote_desktop::end();
        WAYLAND_POINTER_INSIDE.store(false, Ordering::Release);
    }
    for handle in windows {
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

fn done(cx: &mut App) {
    let Some(session) = cx
        .try_global::<SessionWindows>()
        .map(|windows| windows.session.clone())
    else {
        return;
    };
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
    let task = cx.background_executor().spawn(async move {
        let stitcher = worker.join().ok()?;
        let stitched = stitcher.finish()?;
        tracing::info!(
            width = stitched.width,
            height = stitched.height,
            "scrolling capture stitched"
        );
        image::RgbImage::from_raw(stitched.width, stitched.height, stitched.rgb)
            .map(image::DynamicImage::ImageRgb8)
    });
    cx.spawn(async move |cx| {
        cx.background_executor().timer(DONE_HOLD).await;
        cx.update(|cx| {
            close_windows(cx);
        });
        let image = task.await;
        cx.update(|cx| {
            release_desktop_icons(cx);
            if holds_bar {
                crate::controls_window::hold_for_scrolling(false, cx);
            }
        });
        cx.update(|cx| match image {
            Some(image) => crate::screenshot::save_captured(
                image,
                target,
                FROM_LINK
                    .swap(false, Ordering::AcqRel)
                    .then_some(crate::screenshot_entry::AfterCapture::Link(None)),
                cx,
            ),
            None => {
                tracing::error!("scrolling capture produced no image");
                app_windows::screenshot_finished(
                    None,
                    None,
                    false,
                    None,
                    crate::capture_overlay::CaptureOptions::default(),
                    Vec::new(),
                    cx,
                );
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
const LIGHT_PILL_HOVER: gpui::Hsla = gpui::Hsla {
    h: 0.,
    s: 0.,
    l: 1.,
    a: 0.9,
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
                None => with_session(cx, |session, cx| {
                    if session.auto {
                        session.stop_wayland_auto("stopped: a key was pressed");
                        cx.notify();
                    }
                }),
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
    session: gpui::Entity<ScrollSession>,
    #[cfg(target_os = "linux")]
    focus: gpui::FocusHandle,
}

impl Bar {
    fn new(session: gpui::Entity<ScrollSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            #[cfg(target_os = "linux")]
            focus: cx.focus_handle(),
        }
    }
}

/// The picker's Start, before the capture's own bar exists.
fn bar_button(
    id: &'static str,
    icon: &'static str,
    text: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(START_PILL.1))
        .min_w(px(START_PILL.0))
        .px(px(13.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded_full()
        .bg(LIGHT_PILL)
        .hover(|style| style.bg(LIGHT_PILL_HOVER))
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(DARK_TEXT)
        .font_family(crate::theme::UI_FONT)
        .locale_font()
        .child(svg().path(icon).size(px(13.)).text_color(DARK_TEXT))
        .child(text)
}

const HUD_FILL: u32 = 0x28292bd4;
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

/// Wide enough for the hint and every button the bar can show, in the
/// current language, so it never reflows as Auto-Scroll comes and goes.
fn bar_width(cx: &App) -> f32 {
    let text = |label: &str, weight| text_width(label, BAR_TEXT, weight, cx);
    let hint = text(tr::scrolling_capture::bar_hint(), FontWeight::NORMAL) + 16.;
    let divider = 1. + 8.;
    let cancel = text(tr::scrolling_capture::cancel(), FontWeight::MEDIUM) + 20.;
    let auto = if auto_scroll_supported() {
        text(tr::scrolling_capture::auto_scroll(), FontWeight::MEDIUM).max(text(
            tr::scrolling_capture::auto_scroll_stop(),
            FontWeight::MEDIUM,
        )) + 20.
            + BAR_GAP
    } else {
        0.
    };
    let primary = crate::ui::hud::primary_button_width(
        text(tr::scrolling_capture::done(), FontWeight::SEMIBOLD).max(text(
            tr::scrolling_capture::start_capture(),
            FontWeight::SEMIBOLD,
        )),
        RETURN_FINISHES.then(|| text(crate::ui::hud::RETURN_KEY, FontWeight::NORMAL)),
    );
    let gaps = 3. * BAR_GAP;
    hint + divider + cancel + auto + primary + gaps + 2. * BAR_PADDING + 2. + 8.
}

fn hud_button(id: &'static str, text: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(BAR_BUTTON_HEIGHT))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(8.))
        .when(on, |this| this.bg(gpui::hsla(0., 0., 1., 0.12)))
        .hover(|style| style.bg(gpui::hsla(0., 0., 1., 0.08)))
        .cursor_pointer()
        .text_size(px(BAR_TEXT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(HUD_INK)
        .child(text)
}

/// Quick Capture's main button, so Done reads the same in both HUDs.
fn primary_button(id: &'static str, text: &'static str) -> gpui::Stateful<gpui::Div> {
    crate::ui::hud::primary_button(id, text, true, RETURN_FINISHES)
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let phase = session.phase;
        let auto = session.auto;
        let offered = offers_auto_scroll(phase, auto, session.auto_used, session.snapshot.moved);
        #[cfg(target_os = "linux")]
        let offered = offered && session.wayland_auto.declined_at.is_none();
        let primary = match phase {
            Phase::Ready => primary_button(
                "scrolling-capture-start",
                tr::scrolling_capture::start_capture(),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.session
                    .update(cx, |session, cx| session.start_capture(cx));
            })),
            Phase::Capturing | Phase::Finishing => {
                primary_button("scrolling-capture-done", tr::scrolling_capture::done())
                    .on_click(|_, _, cx| cx.defer(done))
            }
        };
        let pill = div()
            .h(px(BAR_HEIGHT))
            .px(px(BAR_PADDING))
            .flex()
            .items_center()
            .gap(px(BAR_GAP))
            .rounded(px(12.))
            .border_1()
            .border_color(HUD_LINE)
            .bg(gpui::rgba(HUD_FILL))
            .shadow_md()
            .child(
                div()
                    .px(px(8.))
                    .flex_shrink(1.)
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(BAR_TEXT))
                    .text_color(HUD_HINT)
                    .child(tr::scrolling_capture::bar_hint()),
            )
            .child(div().mx(px(4.)).w(px(1.)).h(px(20.)).bg(HUD_LINE))
            .child(
                hud_button(
                    "scrolling-capture-cancel",
                    tr::scrolling_capture::cancel(),
                    false,
                )
                .on_click(|_, _, cx| cx.defer(cancel)),
            )
            .when(offered, |this| {
                this.child(
                    hud_button(
                        "scrolling-capture-auto",
                        if auto {
                            tr::scrolling_capture::auto_scroll_stop()
                        } else {
                            tr::scrolling_capture::auto_scroll()
                        },
                        auto,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        #[cfg(target_os = "linux")]
                        let parent = window.wayland_surface();
                        #[cfg(not(target_os = "linux"))]
                        let _ = window;
                        this.session.update(cx, |session, cx| {
                            #[cfg(target_os = "linux")]
                            {
                                session.wayland_auto.parent = parent;
                            }
                            session.toggle_auto(cx)
                        });
                    })),
                )
            })
            .child(primary);
        let root = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family(crate::theme::UI_FONT)
            .locale_font();
        #[cfg(target_os = "linux")]
        let root = wayland_keys(root, &self.focus);
        root.child(pill)
    }
}

/// `CAP_GPUI_AUTO_SCROLLING=x,y,width,height[,auto][,done=SECONDS]`: takes
/// that area of the primary display as if it were drawn (the picker drops
/// synthetic drags), presses Start, optionally Auto-Scroll, and Done after
/// the given time.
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
        if plan.auto {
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

#[derive(Clone, Debug, PartialEq)]
struct HarnessPlan {
    area: Rect,
    auto: bool,
    done_after: Option<f64>,
}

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
    fn moved(shift: i32) -> Step {
        Step::Moved { shift, added: 0 }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn auto_scroll_on_wayland_stops_when_the_page_moves_more_than_its_clicks() {
        // Before the first click, any move is the person's.
        let mut own = OwnScrolls::default();
        assert!(own.foreign(moved(40)));

        // Its own clicks: the first teaches how far one moves the page.
        let mut own = OwnScrolls::default();
        own.posted();
        assert!(!own.foreign(moved(60)));
        assert!(!own.foreign(moved(40)));
        assert!(!own.foreign(Step::Still));
        own.posted();
        assert!(!own.foreign(moved(100)));
        own.posted();
        // A post that moves a little more is still its own.
        assert!(!own.foreign(moved(150)));
        own.posted();
        // The person scrolling too: far past what one click moves.
        assert!(own.foreign(moved(250)));

        // Scrolling back against the clicks is never its own.
        let mut own = OwnScrolls::default();
        own.posted();
        assert!(!own.foreign(moved(80)));
        own.posted();
        assert!(own.foreign(moved(-30)));

        // Lost and still frames never stop it.
        let mut own = OwnScrolls::default();
        own.posted();
        assert!(!own.foreign(Step::Lost));
        assert!(!own.foreign(Step::Still));
        assert!(!own.foreign(moved(0)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_pointer_entered_the_region_only_when_last_seen_at_its_edge() {
        let region = rect(500., 300., 400., 300.);
        assert!(entered_region(region, (500. + 200., 300. - 10.)));
        assert!(entered_region(region, (500. - 30., 400.)));
        assert!(entered_region(region, (900. + 5., 600. + 5.)));
        // Left at the display's edge or far from the region: elsewhere.
        assert!(!entered_region(region, (0., 400.)));
        assert!(!entered_region(region, (700., 1079.)));
        assert!(!entered_region(region, (500. - 40., 400.)));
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
            assert!(x1 <= 600 || x0 >= 1000 || y1 <= 300 || y0 >= 600, "{rect:?}");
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
        let top = controls_top(100., 400., START_PILL.1, 900.);
        assert_eq!(top, 520.);
        assert_eq!(
            controls_top(500., 380., START_PILL.1, 900.),
            500. - CONTROLS_GAP - START_PILL.1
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
        if !auto_scroll_supported() {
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
        assert_eq!((bounds.size().width(), bounds.size().height()), (600., 402.));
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
    fn the_start_row_fits_on_the_display() {
        let (left, row) = start_row(500., 900., 1440.);
        assert_eq!((left, row), (500., 900.));
        let (left, row) = start_row(500., 100., 1440.);
        assert!(row >= START_PILL.0);
        assert_eq!(left + row / 2., 550.);
        let (left, row) = start_row(1400., 40., 1440.);
        assert!(left + row <= 1436.);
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
            "Scroll slowly. Keep only the moving part inside."
        );
        assert_eq!(
            tr::scrolling_capture::picker_hint(),
            "Drag over the area to scroll"
        );
    }

    #[test]
    fn picker_hint_shows_only_at_the_dim_step() {
        assert_eq!(
            picker_hint_text(false, false),
            Some("Drag over the area to scroll")
        );
        assert_eq!(picker_hint_text(true, false), None);
        assert_eq!(picker_hint_text(false, true), None);
        assert_eq!(picker_hint_text(true, true), None);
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
        assert!(!prompt.see(moved));
        assert!(!prompt.see(Step::Lost));
        assert!(!prompt.see(moved));
        for _ in 0..CALM_FRAMES - 1 {
            assert!(!prompt.see(Step::Lost));
        }
        assert!(prompt.see(Step::Lost));
        for _ in 0..30 {
            assert!(prompt.see(Step::Lost));
        }
        for _ in 0..CALM_FRAMES - 1 {
            assert!(prompt.see(Step::Still));
        }
        assert!(!prompt.see(moved));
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
