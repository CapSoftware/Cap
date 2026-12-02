//! Scrolling capture: draw a rectangle over something that scrolls, scroll
//! through it (or let Auto-Scroll do it), and get one long screenshot.
//!
//! The area picker draws the rectangle; [`claim`] takes the area it hands to
//! `take_screenshot` while a scrolling capture is armed. A capture thread
//! then grabs the rectangle about 60 times a second and feeds the frames to
//! [`crate::scroll_stitch`]. Three panels sit around the rectangle and never
//! over it: a dimmed backdrop with a status pill, the Cancel / Done /
//! Auto-Scroll bar, and a live preview of the stitched image. The backdrop
//! and preview let the mouse through, so the scroll wheel reaches the app
//! underneath. Done hands the image to the normal screenshot finish.
//!
//! macOS and Windows. Linux windows cannot let the mouse through yet, so the
//! feature is hidden there.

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
    scroll_stitch::{Axis, Frame, Step, Stitcher},
    theme::LocaleFont as _,
};

/// The store name of the shortcut.
pub const HOTKEY: &str = "scrollingCapture";

/// Past this many lines the status warns that the image is very large.
const LARGE_LINES: usize = 20_000;
/// The stitched image stops growing here (RGB bytes).
const MAX_BYTES: usize = 640 * 1024 * 1024;
/// One grab per display refresh at 60 Hz.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// How often the capture thread redraws the preview.
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);
/// How often the panels read the capture thread's report.
const UI_TICK: Duration = Duration::from_millis(50);
/// How long "Please slow down" stays up after a frame could not be placed.
const SLOW_DOWN_HOLD: Duration = Duration::from_millis(900);
/// The picker's windows close before the first grab; this is the pause the
/// screenshot path gives the compositor to drop them.
const FIRST_GRAB_DELAY: Duration = Duration::from_millis(200);

const BAR_HEIGHT: f32 = 36.;
const BAR_GAP: f32 = 10.;
const PILL_HEIGHT: f32 = 32.;
const PREVIEW_WIDTH: f32 = 200.;
const PREVIEW_GAP: f32 = 16.;
const PREVIEW_MIN_HEIGHT: f32 = 120.;

static PICKER_ARMED: AtomicBool = AtomicBool::new(false);

/// Where the feature is offered: Linux has no way yet to let the mouse
/// through the panels to the app being scrolled.
pub fn supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// Auto-Scroll posts scroll events, which only macOS does here so far.
fn auto_scroll_supported() -> bool {
    cfg!(target_os = "macos")
}

/// The tray item, the shortcut and the all-in-one bar: open the area picker
/// for a scrolling capture.
pub fn start(cx: &mut App) {
    if !supported() {
        tracing::info!("scrolling capture is not available on this platform");
        return;
    }
    if cx.has_global::<SessionWindows>() {
        tracing::info!("a scrolling capture is already running");
        return;
    }
    tracing::info!("scrolling capture: choose the area");
    app_windows::arm_screenshot_picker(TargetType::Area, cx);
    PICKER_ARMED.store(true, Ordering::Release);
}

/// Whether the open area picker is choosing a scrolling capture's area.
pub(crate) fn picker_armed() -> bool {
    PICKER_ARMED.load(Ordering::Acquire)
}

/// Any other picker, or the picker closing, ends the scrolling choice.
pub(crate) fn disarm_picker() {
    PICKER_ARMED.store(false, Ordering::Release);
}

/// The area picker's capture, when a scrolling capture asked for it: the
/// session starts instead of a screenshot. Anything else disarms.
pub(crate) fn claim(target: &ScreenCaptureTarget, cx: &mut App) -> bool {
    if !PICKER_ARMED.swap(false, Ordering::AcqRel) {
        return false;
    }
    if !matches!(target, ScreenCaptureTarget::Area { .. }) {
        return false;
    }
    begin(target.clone(), cx);
    true
}

/// Starts a scrolling capture of an area chosen elsewhere (the all-in-one
/// bar's Scrolling mode), closing whatever picker chose it.
pub fn begin(target: ScreenCaptureTarget, cx: &mut App) {
    disarm_picker();
    app_windows::prepare_for_screenshot_capture(cx);
    let region = match &target {
        ScreenCaptureTarget::Area { screen, bounds } if supported() => {
            Region::resolve(screen, bounds)
        }
        _ => None,
    };
    if cx.has_global::<SessionWindows>() {
        tracing::info!("a scrolling capture is already running");
        return;
    }
    match region {
        Some(region) => open(region, target, cx),
        None => {
            tracing::error!("scrolling capture needs an area on an available display");
            app_windows::screenshot_finished(None, None, false, cx);
        }
    }
}

/// The status pill the picker shows while it waits for the area.
pub(crate) fn picker_prompt() -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(pill(tr::scrolling_capture::drag_prompt(), true))
}

/// Global Escape while a capture runs: cancel it.
pub(crate) fn escape(cx: &mut App) -> bool {
    if !cx.has_global::<SessionWindows>() {
        return false;
    }
    cancel(cx);
    true
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// The selected rectangle, in logical points, rounded to whole points so
/// every grab has the same pixel size.
#[derive(Clone, Debug, PartialEq)]
struct Region {
    display: DisplayId,
    /// The display's logical bounds in global coordinates.
    display_bounds: Rect,
    /// The selection relative to the display.
    local: Rect,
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
}

impl Region {
    fn resolve(display: &DisplayId, bounds: &scap_targets::bounds::LogicalBounds) -> Option<Self> {
        let found = scap_targets::Display::from_id(display)?;
        let logical = found.raw_handle().logical_bounds()?;
        let display_bounds = Rect {
            x: logical.position().x(),
            y: logical.position().y(),
            width: logical.size().width(),
            height: logical.size().height(),
        };
        let local = Rect {
            x: bounds.position().x().round(),
            y: bounds.position().y().round(),
            width: bounds.size().width().round(),
            height: bounds.size().height().round(),
        };
        (local.width >= 16. && local.height >= 16.).then(|| Self {
            display: display.clone(),
            display_bounds,
            local,
        })
    }

    /// The selection in global coordinates.
    fn global(&self) -> Rect {
        Rect {
            x: self.display_bounds.x + self.local.x,
            y: self.display_bounds.y + self.local.y,
            ..self.local
        }
    }
}

/// Where the bar goes, relative to the display: centred under the
/// selection, above it when there is no room below, and inside its bottom
/// edge when there is room for neither.
fn bar_frame(display: Rect, selection: Rect, width: f32) -> Rect {
    let width = width as f64;
    let height = BAR_HEIGHT as f64;
    let gap = BAR_GAP as f64;
    let x = (selection.x + (selection.width - width) / 2.)
        .clamp(4., (display.width - width - 4.).max(4.));
    let below = selection.bottom() + gap;
    let above = selection.y - gap - height;
    let y = if below + height <= display.height - 4. {
        below
    } else if above >= 4. {
        above
    } else {
        selection.bottom() - gap - height
    };
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// The preview's box, relative to the display: beside the selection on the
/// left, or the right when the left has no room, as tall as the selection.
/// `None` when neither side has room.
fn preview_frame(display: Rect, selection: Rect) -> Option<(Rect, Side)> {
    let width = PREVIEW_WIDTH as f64;
    let gap = PREVIEW_GAP as f64;
    let height = selection
        .height
        .max(PREVIEW_MIN_HEIGHT as f64)
        .min(display.height - 8.);
    let y = (selection.bottom() - height).clamp(4., (display.height - height - 4.).max(4.));
    let left = selection.x - gap - width;
    if left >= 8. {
        return Some((
            Rect {
                x: left,
                y,
                width,
                height,
            },
            Side::Left,
        ));
    }
    let right = selection.right() + gap;
    (right + width <= display.width - 8.).then_some((
        Rect {
            x: right,
            y,
            width,
            height,
        },
        Side::Right,
    ))
}

/// The status pill's top edge, relative to the display: above the
/// selection, or under the bar.
fn pill_top(display: Rect, selection: Rect, bar: Rect) -> f64 {
    let above = selection.y - BAR_GAP as f64 - PILL_HEIGHT as f64;
    if above >= 4. && bar.y > selection.y {
        above
    } else if bar.bottom() + BAR_GAP as f64 + PILL_HEIGHT as f64 <= display.height - 4. {
        bar.bottom() + BAR_GAP as f64
    } else {
        4.
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

// ---------------------------------------------------------------------------
// The capture thread
// ---------------------------------------------------------------------------

/// What the capture thread tells the panels.
#[derive(Default)]
struct Report {
    preview: Option<(u32, u32, Vec<u8>)>,
    preview_generation: u64,
    lines: usize,
    moved: bool,
    lost_at: Option<Instant>,
    full: bool,
    cursor_outside: bool,
    auto_ended: bool,
}

struct Shared {
    stop: AtomicBool,
    auto: AtomicBool,
    report: Mutex<Report>,
}

/// Per-frame costs, for the log line at the end.
#[derive(Default)]
struct Timings {
    grab_ms: Vec<f32>,
    stitch_ms: Vec<f32>,
    started: Option<Instant>,
    frames: usize,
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
            "frames={} seconds={seconds:.1} fps={fps:.1} grab_ms p50={:.2} p95={:.2} max={:.2} stitch_ms p50={:.2} p95={:.2} max={:.2}",
            self.frames, grab.0, grab.1, grab.2, stitch.0, stitch.1, stitch.2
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
}

/// A scroll is done once the content moved and then held still, or after
/// this long.
const AUTO_SETTLE: Duration = Duration::from_millis(700);
/// Posts in a row that moved nothing before Auto-Scroll decides it reached
/// the end.
const AUTO_END_AFTER: u32 = 3;

fn run_capture(
    region: Region,
    target: ScreenCaptureTarget,
    shared: Arc<Shared>,
    grabber: Grabber,
    preview_pixels: (u32, u32),
) -> Stitcher {
    let mut stitcher = Stitcher::new(Axis::Vertical, MAX_BYTES);
    let mut timings = Timings::default();
    let mut auto = AutoScroll::default();
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    let mut preview_dirty = false;
    let global = region.global();
    let scroll_step = (region.local.height * 0.3).clamp(40., 300.) as i32;

    std::thread::sleep(FIRST_GRAB_DELAY);
    timings.started = Some(Instant::now());
    while !shared.stop.load(Ordering::Acquire) {
        let tick = Instant::now();
        let frame = grabber.grab(&region, &target);
        let grabbed = tick.elapsed();
        let Some(frame) = frame else {
            std::thread::sleep(FRAME_INTERVAL);
            continue;
        };
        let step = stitcher.push(frame);
        let stitched = tick.elapsed() - grabbed;
        timings.frames += 1;
        timings.grab_ms.push(grabbed.as_secs_f32() * 1000.);
        timings.stitch_ms.push(stitched.as_secs_f32() * 1000.);

        let auto_on = shared.auto.load(Ordering::Acquire);
        let mut cursor_outside = false;
        let mut auto_ended = false;
        if auto_on {
            match cursor_position() {
                Some((x, y)) if !global.contains(x, y) => cursor_outside = true,
                _ => {}
            }
            match step {
                Step::Moved { .. } => {
                    auto.moved_since_post = true;
                    auto.stuck = 0;
                }
                Step::Still if auto.moved_since_post => auto.posted_at = None,
                _ => {}
            }
            if let Some(posted) = auto.posted_at
                && posted.elapsed() >= AUTO_SETTLE
            {
                if !auto.moved_since_post {
                    auto.stuck += 1;
                }
                auto.posted_at = None;
            }
            if auto.stuck >= AUTO_END_AFTER || stitcher.is_full() {
                shared.auto.store(false, Ordering::Release);
                auto = AutoScroll::default();
                auto_ended = true;
            } else if auto.posted_at.is_none() && !cursor_outside {
                let center = (global.x + global.width / 2., global.y + global.height / 2.);
                if post_scroll(center, scroll_step) {
                    auto.posted_at = Some(Instant::now());
                    auto.moved_since_post = false;
                }
            }
        }

        preview_dirty |= matches!(step, Step::Started | Step::Moved { .. });
        let preview = (preview_dirty && last_preview.elapsed() >= PREVIEW_INTERVAL)
            .then(|| stitcher.preview(preview_pixels.0, preview_pixels.1))
            .flatten();
        if preview.is_some() {
            preview_dirty = false;
            last_preview = Instant::now();
        }
        if let Ok(mut report) = shared.report.lock() {
            if let Some(preview) = preview {
                report.preview = Some(preview);
                report.preview_generation += 1;
            }
            report.lines = stitcher.length();
            report.moved |= matches!(step, Step::Moved { .. });
            if step == Step::Lost {
                report.lost_at = Some(Instant::now());
            }
            report.full = stitcher.is_full();
            report.cursor_outside = cursor_outside;
            report.auto_ended |= auto_ended;
        }

        if let Some(rest) = FRAME_INTERVAL.checked_sub(tick.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let summary = timings.summary();
    tracing::info!(
        lines = stitcher.length(),
        "scrolling capture stopped: {summary}"
    );
    if let Ok(path) = std::env::var("CAP_GPUI_SCROLL_STATS") {
        let _ = std::fs::write(path, format!("{summary} lines={}\n", stitcher.length()));
    }
    stitcher
}

/// Grabs the selected rectangle without the cursor.
struct Grabber {
    #[cfg(target_os = "windows")]
    runtime: tokio::runtime::Handle,
}

impl Grabber {
    fn new(cx: &App) -> Self {
        let _ = cx;
        Self {
            #[cfg(target_os = "windows")]
            runtime: gpui_tokio::Tokio::handle(cx),
        }
    }

    #[cfg(target_os = "macos")]
    fn grab(&self, region: &Region, _target: &ScreenCaptureTarget) -> Option<Frame> {
        mac::grab(&region.display, region.local)
    }

    /// The shared screenshot path, one capture per frame: slower than
    /// macOS's, so fast scrolling asks to slow down sooner.
    #[cfg(target_os = "windows")]
    fn grab(&self, _region: &Region, target: &ScreenCaptureTarget) -> Option<Frame> {
        let image = self
            .runtime
            .block_on(cap_recording::screenshot::capture_screenshot(
                target.clone(),
            ))
            .inspect_err(|error| tracing::debug!("scrolling capture grab failed: {error:#}"))
            .ok()?
            .to_rgba8();
        let (width, height) = image.dimensions();
        Frame::new(width, height, image.into_raw())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn grab(&self, _region: &Region, _target: &ScreenCaptureTarget) -> Option<Frame> {
        None
    }
}

fn cursor_position() -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    {
        mac::cursor_position()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn post_scroll(at: (f64, f64), points: i32) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::post_scroll(at, points)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (at, points);
        false
    }
}

/// Whether Cap may post scroll events, asking for it the first time.
fn scroll_events_allowed() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::post_events_allowed()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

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

    const SCROLL_UNIT_PIXEL: u32 = 0;
    const HID_EVENT_TAP: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateImageForRect(display: u32, rect: CGRect) -> *mut c_void;
        fn CGImageGetWidth(image: *mut c_void) -> usize;
        fn CGImageGetHeight(image: *mut c_void) -> usize;
        fn CGImageGetBytesPerRow(image: *mut c_void) -> usize;
        fn CGImageGetBitsPerPixel(image: *mut c_void) -> usize;
        fn CGImageGetDataProvider(image: *mut c_void) -> *mut c_void;
        fn CGDataProviderCopyData(provider: *mut c_void) -> *const c_void;
        fn CGImageRelease(image: *mut c_void);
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
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFDataGetLength(data: *const c_void) -> isize;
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

    unsafe fn copy_bgra(image: *mut c_void) -> Option<Frame> {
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
        let bytes = unsafe {
            let length = CFDataGetLength(data).max(0) as usize;
            std::slice::from_raw_parts(CFDataGetBytePtr(data), length)
        };
        let mut rgba = Vec::with_capacity(width * height * 4);
        if bytes.len() >= stride * (height - 1) + width * 4 {
            for row in 0..height {
                let line = &bytes[row * stride..row * stride + width * 4];
                for pixel in line.chunks_exact(4) {
                    rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
                }
            }
        }
        unsafe { CFRelease(data) };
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

    /// One scroll down by `points`, at `at` in global coordinates.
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

    pub(super) fn post_events_allowed() -> bool {
        unsafe { CGPreflightPostEventAccess() || CGRequestPostEventAccess() }
    }
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

/// What the status pill says, most urgent first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Full,
    NeedsPermission,
    SlowDown,
    VeryLarge,
    MoveCursorHere,
    ScrollSlowly,
    Quiet,
}

impl Status {
    fn text(self) -> Option<&'static str> {
        Some(match self {
            Self::Full => tr::scrolling_capture::full(),
            Self::NeedsPermission => tr::scrolling_capture::needs_permission(),
            Self::SlowDown => tr::scrolling_capture::slow_down(),
            Self::VeryLarge => tr::scrolling_capture::very_large(),
            Self::MoveCursorHere => tr::scrolling_capture::move_cursor_here(),
            Self::ScrollSlowly => tr::scrolling_capture::scroll_slowly(),
            Self::Quiet => return None,
        })
    }

    fn warns(self) -> bool {
        matches!(
            self,
            Self::Full | Self::NeedsPermission | Self::SlowDown | Self::VeryLarge
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Snapshot {
    lines: usize,
    moved: bool,
    slow_down: bool,
    full: bool,
    cursor_outside: bool,
}

fn status(snapshot: Snapshot, auto: bool, needs_permission: bool) -> Status {
    if snapshot.full {
        Status::Full
    } else if needs_permission {
        Status::NeedsPermission
    } else if snapshot.slow_down {
        Status::SlowDown
    } else if snapshot.lines >= LARGE_LINES {
        Status::VeryLarge
    } else if auto && snapshot.cursor_outside {
        Status::MoveCursorHere
    } else if !snapshot.moved {
        Status::ScrollSlowly
    } else {
        Status::Quiet
    }
}

pub struct ScrollSession {
    region: Region,
    target: ScreenCaptureTarget,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<Stitcher>>,
    snapshot: Snapshot,
    auto: bool,
    needs_permission: bool,
    finishing: bool,
    preview: Option<Arc<RenderImage>>,
    preview_generation: u64,
    preview_box: Option<(Rect, Side)>,
    pill_top: f64,
    _tick: Task<()>,
}

impl ScrollSession {
    fn status(&self) -> Status {
        status(self.snapshot, self.auto, self.needs_permission)
    }

    fn read_report(&mut self, cx: &mut Context<Self>) {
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
                full: report.full,
                cursor_outside: report.cursor_outside,
            };
            if snapshot != self.snapshot {
                self.snapshot = snapshot;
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
        if !auto_scroll_supported() || self.finishing {
            return;
        }
        if self.auto {
            self.auto = false;
        } else if scroll_events_allowed() {
            self.needs_permission = false;
            self.auto = true;
        } else {
            tracing::info!("auto-scroll needs permission to post scroll events");
            self.needs_permission = true;
            crate::permissions::open_permission_settings(
                crate::permissions::OSPermission::Accessibility,
            );
        }
        self.shared.auto.store(self.auto, Ordering::Release);
        cx.notify();
    }
}

struct SessionWindows {
    session: gpui::Entity<ScrollSession>,
    windows: Vec<gpui::AnyWindowHandle>,
}

impl Global for SessionWindows {}

fn open(region: Region, target: ScreenCaptureTarget, cx: &mut App) {
    let display = region.display_bounds;
    let selection = region.local;
    let bar_width = if auto_scroll_supported() { 312. } else { 196. };
    let bar = bar_frame(display, selection, bar_width);
    let preview_box = preview_frame(display, selection);
    let pill_top = pill_top(display, selection, bar);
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

    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        auto: AtomicBool::new(false),
        report: Mutex::new(Report::default()),
    });
    let grabber = Grabber::new(cx);
    let worker = {
        let (region, target, shared) = (region.clone(), target.clone(), shared.clone());
        std::thread::Builder::new()
            .name("scrolling-capture".into())
            .spawn(move || run_capture(region, target, shared, grabber, preview_pixels))
    };
    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            tracing::error!("scrolling capture thread failed to start: {error}");
            app_windows::screenshot_finished(None, None, false, cx);
            return;
        }
    };

    let session = cx.new(|cx: &mut Context<ScrollSession>| {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UI_TICK).await;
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
            shared,
            worker: Some(worker),
            snapshot: Snapshot::default(),
            auto: false,
            needs_permission: false,
            finishing: false,
            preview: None,
            preview_generation: 0,
            preview_box,
            pill_top,
            _tick: tick,
        }
    });

    let mut windows = Vec::new();
    let level = platform::target_overlay_level();
    if let Some(handle) = open_panel(display, false, level, cx, {
        let session = session.clone();
        move |_, cx| Backdrop::new(session, cx)
    }) {
        windows.push(handle.into());
    }
    if let Some((frame, _)) = preview_box {
        let frame = Rect {
            x: display.x + frame.x,
            y: display.y + frame.y,
            ..frame
        };
        if let Some(handle) = open_panel(frame, false, level, cx, {
            let session = session.clone();
            move |_, cx| Preview::new(session, cx)
        }) {
            windows.push(handle.into());
        }
    }
    let bar_global = Rect {
        x: display.x + bar.x,
        y: display.y + bar.y,
        ..bar
    };
    match open_panel(bar_global, true, level, cx, {
        let session = session.clone();
        move |_, cx| Bar::new(session, cx)
    }) {
        Some(handle) => windows.push(handle.into()),
        None => {
            // No way to finish without the bar: give up cleanly.
            tracing::error!("scrolling capture bar failed to open");
            cx.set_global(SessionWindows { session, windows });
            cancel(cx);
            return;
        }
    }
    platform::register_escape_hotkey();
    cx.set_global(SessionWindows { session, windows });
    tracing::info!(
        x = region.local.x,
        y = region.local.y,
        width = region.local.width,
        height = region.local.height,
        "scrolling capture started"
    );
}

/// Opens a borderless panel at `frame` (global logical coordinates), kept
/// out of captures. `interactive: false` lets the mouse through.
fn open_panel<V: Render + 'static>(
    frame: Rect,
    interactive: bool,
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
    platform::set_window_capture_hidden(&native, true);
    if !interactive && !platform::set_window_click_through(&native, true) {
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

fn close_windows(cx: &mut App) -> Option<gpui::Entity<ScrollSession>> {
    if !cx.has_global::<SessionWindows>() {
        return None;
    }
    let SessionWindows { session, windows } = cx.remove_global::<SessionWindows>();
    for handle in windows {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    if crate::target_overlay::TargetSelect::global(cx)
        .read(cx)
        .mode
        .is_none()
    {
        platform::unregister_escape_hotkey();
    }
    Some(session)
}

fn cancel(cx: &mut App) {
    let Some(session) = close_windows(cx) else {
        return;
    };
    session.update(cx, |session, _| {
        session.shared.stop.store(true, Ordering::Release);
        // The thread ends on its own within a frame; nothing waits for it.
        session.worker.take();
    });
    tracing::info!("scrolling capture cancelled");
    crate::recordings_overlay::screenshot_captured(None, cx);
    app_windows::dismiss_target_overlays(cx);
}

fn done(cx: &mut App) {
    if !cx.has_global::<SessionWindows>() {
        return;
    }
    let session = cx.global::<SessionWindows>().session.clone();
    let worker = session.update(cx, |session, cx| {
        if session.finishing {
            return None;
        }
        session.finishing = true;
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
        let image = task.await;
        cx.update(|cx| {
            // Cancelled while the image was being put together.
            if close_windows(cx).is_none() {
                return;
            }
            match image {
                Some(image) => crate::screenshot::save_captured(image, target, cx),
                None => {
                    tracing::error!("scrolling capture produced no image");
                    app_windows::screenshot_finished(None, None, false, cx);
                }
            }
        });
    })
    .detach();
}

// ---------------------------------------------------------------------------
// Panels
// ---------------------------------------------------------------------------

fn pill(text: &'static str, light: bool) -> gpui::Div {
    let (bg, fg) = if light {
        (gpui::hsla(0., 0., 0.97, 0.96), gpui::hsla(0., 0., 0.08, 1.))
    } else {
        (gpui::hsla(0., 0., 0.12, 0.94), gpui::hsla(0., 0., 1., 1.))
    };
    div()
        .h(px(PILL_HEIGHT))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded_full()
        .bg(bg)
        .shadow_md()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .font_family(crate::theme::UI_FONT)
        .locale_font()
        .child(text)
}

/// The dimmed screen around the selection, its outline and the status pill.
struct Backdrop {
    session: gpui::Entity<ScrollSession>,
}

impl Backdrop {
    fn new(session: gpui::Entity<ScrollSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self { session }
    }
}

impl Render for Backdrop {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let display = session.region.display_bounds;
        let s = session.region.local;
        let dim = gpui::hsla(0., 0., 0., 0.4);
        let band = |x: f64, y: f64, w: f64, h: f64| {
            div()
                .absolute()
                .left(px(x as f32))
                .top(px(y as f32))
                .w(px(w.max(0.) as f32))
                .h(px(h.max(0.) as f32))
                .bg(dim)
        };
        let outline = div()
            .absolute()
            .left(px(s.x as f32 - 1.))
            .top(px(s.y as f32 - 1.))
            .w(px(s.width as f32 + 2.))
            .h(px(s.height as f32 + 2.))
            .border_1()
            .border_color(gpui::hsla(0., 0., 1., 0.55));
        let status = session.status();
        let status_pill = status.text().map(|text| {
            div()
                .absolute()
                .left(px(s.x as f32))
                .w(px(s.width as f32))
                .top(px(session.pill_top as f32))
                .flex()
                .justify_center()
                .child(pill(text, !status.warns()))
        });
        div()
            .size_full()
            .relative()
            .child(band(0., 0., display.width, s.y))
            .child(band(
                0.,
                s.bottom(),
                display.width,
                display.height - s.bottom(),
            ))
            .child(band(0., s.y, s.x, s.height))
            .child(band(s.right(), s.y, display.width - s.right(), s.height))
            .child(outline)
            .children(status_pill)
    }
}

/// The live preview of the stitched image.
struct Preview {
    session: gpui::Entity<ScrollSession>,
    painted: Option<Arc<RenderImage>>,
}

impl Preview {
    fn new(session: gpui::Entity<ScrollSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            painted: None,
        }
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let image = session.preview.clone();
        let side = session.preview_box.map_or(Side::Left, |(_, side)| side);
        if let Some(previous) = self.painted.take()
            && image
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(&previous, current))
        {
            let _ = window.drop_image(previous);
        }
        self.painted = image.clone();
        let element = image.map(|image| {
            let size = image.size(0);
            let scale = window.scale_factor().max(1.);
            let (box_width, box_height) = session
                .preview_box
                .map_or((PREVIEW_WIDTH, PREVIEW_MIN_HEIGHT), |(frame, _)| {
                    (frame.width as f32, frame.height as f32)
                });
            let natural_w = size.width.0 as f32 / scale;
            let natural_h = size.height.0 as f32 / scale;
            let fit = (box_width / natural_w).min(box_height / natural_h).min(1.);
            img(image)
                .w(px(natural_w * fit))
                .h(px(natural_h * fit))
                .rounded(px(4.))
                .border_1()
                .border_color(gpui::hsla(0., 0., 1., 0.35))
                .shadow_lg()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .when(side == Side::Left, |this| this.items_end())
            .when(side == Side::Right, |this| this.items_start())
            .children(element)
    }
}

/// Cancel, Done and Auto-Scroll.
struct Bar {
    session: gpui::Entity<ScrollSession>,
}

impl Bar {
    fn new(session: gpui::Entity<ScrollSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self { session }
    }
}

fn bar_button(
    id: &'static str,
    icon: &'static str,
    text: &'static str,
    light: bool,
) -> gpui::Stateful<gpui::Div> {
    let (bg, hover, fg) = if light {
        (
            gpui::hsla(0., 0., 0.97, 0.98),
            gpui::hsla(0., 0., 0.9, 1.),
            gpui::hsla(0., 0., 0.08, 1.),
        )
    } else {
        (
            gpui::hsla(0., 0., 0.14, 0.95),
            gpui::hsla(0., 0., 0.22, 0.98),
            gpui::hsla(0., 0., 1., 1.),
        )
    };
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded_full()
        .bg(bg)
        .hover(move |style| style.bg(hover))
        .shadow_md()
        .cursor_pointer()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(svg().path(icon).size(px(12.)).text_color(fg))
        .child(text)
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let auto = session.auto;
        let finishing = session.finishing;
        let auto_chip = auto_scroll_supported().then(|| {
            let fg = if auto {
                gpui::hsla(0.0, 0.85, 0.6, 1.)
            } else {
                gpui::hsla(0., 0., 1., 1.)
            };
            div()
                .id("scrolling-capture-auto")
                .h(px(24.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded_full()
                .bg(gpui::hsla(0., 0., 0.14, 0.95))
                .hover(|style| style.bg(gpui::hsla(0., 0., 0.22, 0.98)))
                .shadow_md()
                .cursor_pointer()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(gpui::hsla(0., 0., 1., 1.))
                .child(div().size(px(7.)).rounded_full().bg(fg))
                .child(if auto {
                    tr::scrolling_capture::auto_scroll_stop()
                } else {
                    tr::scrolling_capture::auto_scroll()
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.session
                        .update(cx, |session, cx| session.toggle_auto(cx));
                }))
        });
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .when(finishing, |this| this.opacity(0.6))
            .child(
                bar_button(
                    "scrolling-capture-cancel",
                    "icons/x.svg",
                    tr::scrolling_capture::cancel(),
                    false,
                )
                .on_click(|_, _, cx| cx.defer(cancel)),
            )
            .child(
                bar_button(
                    "scrolling-capture-done",
                    "icons/check.svg",
                    tr::scrolling_capture::done(),
                    true,
                )
                .on_click(|_, _, cx| cx.defer(done)),
            )
            .children(auto_chip)
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// `CAP_GPUI_AUTO_SCROLLING=x,y,width,height[,auto][,done=SECONDS]`: open
/// the picker, take that area of the primary display as if it were drawn,
/// optionally turn on Auto-Scroll, and press Done after the given time.
/// Synthetic drags are dropped by the picker, so this stands in for one.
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
            let display = scap_targets::Display::primary();
            let bounds = scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(plan.area.x, plan.area.y),
                scap_targets::bounds::LogicalSize::new(plan.area.width, plan.area.height),
            );
            crate::screenshot::take_screenshot(
                ScreenCaptureTarget::Area {
                    screen: display.id(),
                    bounds,
                },
                cx,
            );
        });
        if plan.auto {
            wait(1000).await;
            cx.update(|cx| {
                if let Some(windows) = cx.try_global::<SessionWindows>() {
                    let session = windows.session.clone();
                    session.update(cx, |session, cx| session.toggle_auto(cx));
                }
            });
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

    #[test]
    fn the_bar_sits_under_the_selection_then_above_then_inside() {
        let middle = rect(300., 100., 600., 500.);
        let bar = bar_frame(DISPLAY, middle, 312.);
        assert_eq!(bar.y, middle.bottom() + BAR_GAP as f64);
        assert_eq!(bar.x + bar.width / 2., middle.x + middle.width / 2.);

        let low = rect(300., 300., 600., 590.);
        let bar = bar_frame(DISPLAY, low, 312.);
        assert_eq!(bar.bottom(), low.y - BAR_GAP as f64);

        let full = rect(0., 0., 1440., 900.);
        let bar = bar_frame(DISPLAY, full, 312.);
        assert!(bar.y > 0. && bar.bottom() < 900.);
    }

    #[test]
    fn the_bar_stays_on_the_display() {
        let edge = rect(1300., 100., 140., 300.);
        let bar = bar_frame(DISPLAY, edge, 312.);
        assert!(bar.right() <= DISPLAY.width - 4.);
        let left = rect(0., 100., 60., 300.);
        assert!(bar_frame(DISPLAY, left, 312.).x >= 4.);
    }

    #[test]
    fn the_preview_goes_left_then_right_then_nowhere() {
        let (frame, side) = preview_frame(DISPLAY, rect(500., 100., 400., 600.)).unwrap();
        assert_eq!(side, Side::Left);
        assert_eq!(frame.right(), 500. - PREVIEW_GAP as f64);
        assert_eq!(frame.bottom(), 700.);

        let (frame, side) = preview_frame(DISPLAY, rect(40., 100., 400., 600.)).unwrap();
        assert_eq!(side, Side::Right);
        assert_eq!(frame.x, 440. + PREVIEW_GAP as f64);

        assert!(preview_frame(DISPLAY, rect(40., 100., 1300., 600.)).is_none());
    }

    #[test]
    fn the_preview_is_never_shorter_than_its_minimum() {
        let (frame, _) = preview_frame(DISPLAY, rect(500., 400., 400., 40.)).unwrap();
        assert_eq!(frame.height, PREVIEW_MIN_HEIGHT as f64);
        assert!(frame.y >= 4.);
    }

    #[test]
    fn panels_never_cover_the_selection() {
        for selection in [
            rect(500., 100., 400., 600.),
            rect(40., 60., 400., 700.),
            rect(300., 300., 600., 590.),
            rect(200., 5., 900., 840.),
        ] {
            let bar = bar_frame(DISPLAY, selection, 312.);
            let overlaps = |other: Rect| {
                other.x < selection.right()
                    && other.right() > selection.x
                    && other.y < selection.bottom()
                    && other.bottom() > selection.y
            };
            if selection.height < DISPLAY.height - 2. * (BAR_HEIGHT + BAR_GAP) as f64 - 8. {
                assert!(!overlaps(bar), "{selection:?} {bar:?}");
            }
            if let Some((preview, _)) = preview_frame(DISPLAY, selection) {
                assert!(!overlaps(preview), "{selection:?} {preview:?}");
            }
        }
    }

    #[test]
    fn the_status_says_the_most_urgent_thing() {
        let quiet = Snapshot {
            lines: 4000,
            moved: true,
            ..Snapshot::default()
        };
        assert_eq!(
            status(Snapshot::default(), false, false),
            Status::ScrollSlowly
        );
        assert_eq!(status(quiet, false, false), Status::Quiet);
        let outside = Snapshot {
            cursor_outside: true,
            ..quiet
        };
        assert_eq!(status(outside, true, false), Status::MoveCursorHere);
        assert_eq!(status(outside, false, false), Status::Quiet);
        let large = Snapshot {
            lines: LARGE_LINES,
            ..outside
        };
        assert_eq!(status(large, true, false), Status::VeryLarge);
        let fast = Snapshot {
            slow_down: true,
            ..large
        };
        assert_eq!(status(fast, true, false), Status::SlowDown);
        assert_eq!(status(fast, true, true), Status::NeedsPermission);
        let full = Snapshot { full: true, ..fast };
        assert_eq!(status(full, true, true), Status::Full);
        assert!(Status::SlowDown.warns());
        assert!(!Status::ScrollSlowly.warns());
        assert_eq!(Status::Quiet.text(), None);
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
    fn the_picker_choice_is_one_shot() {
        disarm_picker();
        assert!(!picker_armed());
        PICKER_ARMED.store(true, Ordering::Release);
        assert!(picker_armed());
        disarm_picker();
        assert!(!picker_armed());
    }

    #[test]
    fn english_strings() {
        assert_eq!(tr::scrolling_capture::menu(), "Scrolling Capture");
        assert_eq!(
            tr::scrolling_capture::drag_prompt(),
            "Drag to capture the scrolling part of the screen."
        );
        assert_eq!(tr::scrolling_capture::slow_down(), "Please slow down...");
        assert_eq!(
            tr::scrolling_capture::very_large(),
            "Screenshot is very large"
        );
        assert_eq!(
            tr::scrolling_capture::move_cursor_here(),
            "Move cursor here to start scrolling"
        );
        assert_eq!(
            tr::scrolling_capture::scroll_slowly(),
            "Slowly scroll down the content"
        );
        assert_eq!(tr::scrolling_capture::cancel(), "Cancel");
        assert_eq!(tr::scrolling_capture::done(), "Done");
        assert_eq!(tr::scrolling_capture::auto_scroll(), "Auto-Scroll");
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
