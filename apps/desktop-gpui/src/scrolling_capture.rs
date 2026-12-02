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

const STORE_SECTION: &str = "scrolling_capture";
const GUIDE_SHOWN: &str = "guideShown";

const LARGE_LINES: usize = 20_000;
const MAX_BYTES: usize = 640 * 1024 * 1024;
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);
const UI_TICK: Duration = Duration::from_millis(50);
const SLOW_DOWN_HOLD: Duration = Duration::from_millis(900);
/// The pause the screenshot path gives the compositor to drop the picker's
/// windows before the first grab.
const FIRST_GRAB_DELAY: Duration = Duration::from_millis(200);

const ROW_HEIGHT: f32 = 30.;
const ROW_GAP: f32 = 6.;
const BAR_HEIGHT: f32 = ROW_HEIGHT * 2. + ROW_GAP;
const BAR_MIN_WIDTH: f32 = 340.;
const BAR_GAP: f32 = 8.;
const PILL_HEIGHT: f32 = 32.;
const PREVIEW_WIDTH: f32 = 200.;
const PREVIEW_MIN_HEIGHT: f32 = 120.;
/// The right-hand preview leaves room for the scroll indicator between it
/// and the region.
const PREVIEW_GAP_RIGHT: f32 = 44.;
const PREVIEW_GAP_LEFT: f32 = 16.;
const INDICATOR_SIZE: (f32, f32) = (24., 46.);
const INDICATOR_GAP: f32 = 8.;
const GUIDE_SIZE: (f32, f32) = (600., 450.);
/// The screenshot editor renders through wgpu's default limits, whose
/// largest texture side is 8192, so a longer capture opens in the system
/// viewer instead of failing in the editor.
pub(crate) const EDITOR_MAX_SIDE: u32 = 8192;

static PICKER_ARMED: AtomicBool = AtomicBool::new(false);

pub fn supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

fn auto_scroll_supported() -> bool {
    cfg!(target_os = "macos")
}

pub fn start(cx: &mut App) {
    if !supported() {
        tracing::info!("scrolling capture is not available on this platform");
        return;
    }
    if cx.has_global::<SessionWindows>() || cx.has_global::<GuideWindow>() {
        tracing::info!("a scrolling capture is already running");
        return;
    }
    if !guide_shown() {
        open_guide(GuideThen::ChooseArea, None, cx);
        return;
    }
    choose_area(cx);
}

fn choose_area(cx: &mut App) {
    tracing::info!("scrolling capture: choose the area");
    app_windows::arm_screenshot_picker(TargetType::Area, cx);
    PICKER_ARMED.store(true, Ordering::Release);
}

pub(crate) fn picker_armed() -> bool {
    PICKER_ARMED.load(Ordering::Acquire)
}

pub(crate) fn disarm_picker() {
    PICKER_ARMED.store(false, Ordering::Release);
}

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

/// Starts a scrolling capture of an area chosen elsewhere, such as the
/// all-in-one bar's Scrolling mode.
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

pub(crate) fn picker_prompt() -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(pill(tr::scrolling_capture::drag_prompt(), true))
}

pub(crate) fn escape(cx: &mut App) -> bool {
    if cx.has_global::<GuideWindow>() {
        close_guide(cx);
        return true;
    }
    if !cx.has_global::<SessionWindows>() {
        return false;
    }
    cancel(cx);
    true
}

fn guide_shown() -> bool {
    crate::store::store_section(STORE_SECTION)
        .get(GUIDE_SHOWN)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn set_guide_shown() {
    let saved = crate::store::update_store_section(STORE_SECTION, |section| {
        section.insert(GUIDE_SHOWN.into(), serde_json::Value::Bool(true));
        true
    });
    if !saved {
        tracing::warn!("could not remember that the scrolling capture guide was shown");
    }
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Rounded to whole points so every grab has the same pixel size.
#[derive(Clone, Debug, PartialEq)]
struct Region {
    display: DisplayId,
    display_bounds: Rect,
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

    fn offset(self, by: Rect) -> Rect {
        Rect {
            x: by.x + self.x,
            y: by.y + self.y,
            ..self
        }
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

    fn global(&self) -> Rect {
        self.local.offset(self.display_bounds)
    }
}

/// Under the region, above it when there is no room below, and inside its
/// bottom edge when there is room for neither (a region as tall as the
/// display).
fn bar_frame(display: Rect, selection: Rect) -> Rect {
    let widest = display.width - 8.;
    let width = selection
        .width
        .clamp((BAR_MIN_WIDTH as f64).min(widest), widest);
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

fn preview_frame(display: Rect, selection: Rect) -> Option<(Rect, Side)> {
    let width = PREVIEW_WIDTH as f64;
    let tallest = display.height - 8.;
    let height = selection
        .height
        .clamp((PREVIEW_MIN_HEIGHT as f64).min(tallest), tallest);
    let y = (selection.bottom() - height).clamp(4., (display.height - height - 4.).max(4.));
    let right = selection.right() + PREVIEW_GAP_RIGHT as f64;
    if right + width <= display.width - 8. {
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
    let left = selection.x - PREVIEW_GAP_LEFT as f64 - width;
    (left >= 8.).then_some((
        Rect {
            x: left,
            y,
            width,
            height,
        },
        Side::Left,
    ))
}

fn indicator_frame(display: Rect, selection: Rect) -> Option<Rect> {
    let (width, height) = (INDICATOR_SIZE.0 as f64, INDICATOR_SIZE.1 as f64);
    let x = selection.right() + INDICATOR_GAP as f64;
    (x + width <= display.width - 4. && selection.height >= height).then(|| Rect {
        x,
        y: selection.y + (selection.height - height) / 2.,
        width,
        height,
    })
}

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
) -> AnyDirection {
    let mut stitcher = AnyDirection::new(MAX_BYTES);
    let mut timings = Timings::default();
    let mut auto = AutoScroll::default();
    let mut last_preview: Option<Instant> = None;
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
        let stitched = tick.elapsed().saturating_sub(grabbed);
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
            cursor_outside = cursor_position().is_some_and(|(x, y)| !global.contains(x, y));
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

    use core_foundation::base::TCFType;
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
    const HID_EVENT_TAP: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateImageForRect(display: u32, rect: CGRect) -> CGImageRef;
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

    pub(super) fn post_events_allowed() -> bool {
        unsafe { CGPreflightPostEventAccess() || CGRequestPostEventAccess() }
    }
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Capturing,
    Finishing,
}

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

fn status(phase: Phase, snapshot: Snapshot, auto: bool, needs_permission: bool) -> Status {
    if phase == Phase::Ready {
        Status::Quiet
    } else if snapshot.full {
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

/// Auto-Scroll is offered until the user scrolls by hand.
fn shows_auto_chip(phase: Phase, auto: bool, auto_used: bool, moved: bool) -> bool {
    auto_scroll_supported() && phase != Phase::Ready && (auto || auto_used || !moved)
}

pub struct ScrollSession {
    region: Region,
    target: ScreenCaptureTarget,
    shared: Arc<Shared>,
    grabber: Option<Grabber>,
    worker: Option<std::thread::JoinHandle<AnyDirection>>,
    preview_pixels: (u32, u32),
    phase: Phase,
    snapshot: Snapshot,
    auto: bool,
    auto_used: bool,
    needs_permission: bool,
    preview: Option<Arc<RenderImage>>,
    preview_generation: u64,
    preview_box: Option<(Rect, Side)>,
    indicator: Option<Rect>,
    pill_top: f64,
    _tick: Task<()>,
}

impl ScrollSession {
    fn status(&self) -> Status {
        status(self.phase, self.snapshot, self.auto, self.needs_permission)
    }

    fn start_capture(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Ready {
            return;
        }
        let Some(grabber) = self.grabber.take() else {
            return;
        };
        let (region, target, shared, preview_pixels) = (
            self.region.clone(),
            self.target.clone(),
            self.shared.clone(),
            self.preview_pixels,
        );
        let worker = std::thread::Builder::new()
            .name("scrolling-capture".into())
            .spawn(move || run_capture(region, target, shared, grabber, preview_pixels));
        match worker {
            Ok(worker) => {
                self.worker = Some(worker);
                self.phase = Phase::Capturing;
                tracing::info!("scrolling capture started");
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
        if !auto_scroll_supported() || self.phase != Phase::Capturing {
            return;
        }
        if self.auto {
            self.auto = false;
        } else if scroll_events_allowed() {
            self.needs_permission = false;
            self.auto = true;
            self.auto_used = true;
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
    let bar = bar_frame(display, selection);
    let preview_box = preview_frame(display, selection);
    let indicator = indicator_frame(display, selection);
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
            grabber: Some(grabber),
            worker: None,
            preview_pixels,
            phase: Phase::Ready,
            snapshot: Snapshot::default(),
            auto: false,
            auto_used: false,
            needs_permission: false,
            preview: None,
            preview_generation: 0,
            preview_box,
            indicator,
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
    if let Some((frame, _)) = preview_box
        && let Some(handle) = open_panel(frame.offset(display), false, level, cx, {
            let session = session.clone();
            move |_, cx| Preview::new(session, cx)
        })
    {
        windows.push(handle.into());
    }
    match open_panel(bar.offset(display), true, level, cx, {
        let session = session.clone();
        move |_, cx| Bar::new(session, cx)
    }) {
        Some(handle) => windows.push(handle.into()),
        None => {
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
        "scrolling capture region chosen"
    );
}

/// `interactive: false` lets the mouse through.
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

fn escape_still_needed(cx: &App) -> bool {
    cx.has_global::<SessionWindows>()
        || cx.has_global::<GuideWindow>()
        || crate::target_overlay::TargetSelect::global(cx)
            .read(cx)
            .mode
            .is_some()
}

fn close_windows(cx: &mut App) -> Option<gpui::Entity<ScrollSession>> {
    let (session, windows) = cx
        .try_global::<SessionWindows>()
        .map(|current| (current.session.clone(), current.windows.clone()))?;
    cx.remove_global::<SessionWindows>();
    for handle in windows {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    close_guide(cx);
    if !escape_still_needed(cx) {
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
            // Cancelled while the image was put together, possibly with a
            // new capture open since: only the session that asked finishes.
            let current = cx
                .try_global::<SessionWindows>()
                .is_some_and(|windows| windows.session == session);
            if !current {
                return;
            }
            close_windows(cx);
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
        let moving = session.phase == Phase::Capturing && session.snapshot.moved;
        let indicator = session
            .indicator
            .filter(|_| session.phase != Phase::Ready)
            .map(|frame| {
                div()
                    .absolute()
                    .left(px(frame.x as f32))
                    .top(px(frame.y as f32))
                    .w(px(frame.width as f32))
                    .h(px(frame.height as f32))
                    .rounded_full()
                    .bg(gpui::hsla(0., 0., 0.12, 0.92))
                    .shadow_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path("icons/arrow-down.svg")
                            .size(px(12.))
                            .text_color(gpui::hsla(0., 0., 1., if moving { 1. } else { 0.6 })),
                    )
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
            .children(indicator)
            .children(status_pill)
    }
}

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
        let side = session.preview_box.map_or(Side::Right, |(_, side)| side);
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
        let phase = session.phase;
        let auto = session.auto;
        let chip =
            shows_auto_chip(phase, auto, session.auto_used, session.snapshot.moved).then(|| {
                let dot = if auto {
                    gpui::hsla(0.0, 0.85, 0.6, 1.)
                } else {
                    gpui::hsla(0., 0., 1., 1.)
                };
                div()
                    .id("scrolling-capture-auto")
                    .h(px(24.))
                    .px(px(10.))
                    .mr(px(150.))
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
                    .child(div().size(px(7.)).rounded_full().bg(dot))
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
        let row = || {
            div()
                .h(px(ROW_HEIGHT))
                .w_full()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.))
        };
        let actions = match phase {
            Phase::Ready => row()
                .child(
                    bar_button(
                        "scrolling-capture-start",
                        "icons/arrow-down.svg",
                        tr::scrolling_capture::start_capture(),
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.session
                            .update(cx, |session, cx| session.start_capture(cx));
                    })),
                )
                .child(
                    div()
                        .id("scrolling-capture-help")
                        .absolute()
                        .right(px(0.))
                        .size(px(24.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::hsla(0., 0., 0.14, 0.95))
                        .hover(|style| style.bg(gpui::hsla(0., 0., 0.22, 0.98)))
                        .shadow_md()
                        .cursor_pointer()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::hsla(0., 0., 1., 1.))
                        .child("?")
                        .on_click(|_, _, cx| {
                            cx.defer(|cx| open_guide(GuideThen::StartCapture, None, cx));
                        }),
                ),
            Phase::Capturing | Phase::Finishing => row()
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
                ),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(ROW_GAP))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .when(phase == Phase::Finishing, |this| this.opacity(0.6))
            .child(row().children(chip))
            .child(actions)
    }
}

// ---------------------------------------------------------------------------
// First-use guide
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuideThen {
    ChooseArea,
    StartCapture,
}

const GUIDE_PAGES: usize = 4;

struct GuideWindow(WindowHandle<Guide>);

impl Global for GuideWindow {}

struct Guide {
    page: usize,
    then: GuideThen,
}

fn open_guide(then: GuideThen, display: Option<Rect>, cx: &mut App) {
    if cx.has_global::<GuideWindow>() {
        return;
    }
    let display = display
        .or_else(|| {
            cx.try_global::<SessionWindows>()
                .map(|windows| windows.session.read(cx).region.display_bounds)
        })
        .or_else(|| {
            let found = scap_targets::Display::get_containing_cursor()
                .unwrap_or_else(scap_targets::Display::primary);
            let logical = found.raw_handle().logical_bounds()?;
            Some(Rect {
                x: logical.position().x(),
                y: logical.position().y(),
                width: logical.size().width(),
                height: logical.size().height(),
            })
        });
    let Some(display) = display else {
        if then == GuideThen::ChooseArea {
            choose_area(cx);
        }
        return;
    };
    let (width, height) = (GUIDE_SIZE.0 as f64, GUIDE_SIZE.1 as f64);
    let frame = Rect {
        x: display.x + (display.width - width) / 2.,
        y: display.y + (display.height - height) / 2.,
        width,
        height,
    };
    let level = platform::target_overlay_level();
    let Some(handle) = open_panel(frame, true, level, cx, move |_, _| Guide { page: 0, then })
    else {
        if then == GuideThen::ChooseArea {
            choose_area(cx);
        }
        return;
    };
    cx.set_global(GuideWindow(handle));
    platform::register_escape_hotkey();
}

fn close_guide(cx: &mut App) {
    let Some(handle) = cx.try_global::<GuideWindow>().map(|guide| guide.0) else {
        return;
    };
    cx.remove_global::<GuideWindow>();
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
    set_guide_shown();
    if !escape_still_needed(cx) {
        platform::unregister_escape_hotkey();
    }
}

fn finish_guide(then: GuideThen, cx: &mut App) {
    close_guide(cx);
    match then {
        GuideThen::ChooseArea => choose_area(cx),
        GuideThen::StartCapture => with_session(cx, |session, cx| session.start_capture(cx)),
    }
}

impl Guide {
    fn advance(&mut self, cx: &mut Context<Self>) {
        if self.page + 1 < GUIDE_PAGES {
            self.page += 1;
            cx.notify();
        } else {
            let then = self.then;
            cx.defer(move |cx| finish_guide(then, cx));
        }
    }
}

fn guide_page(page: usize) -> (&'static str, Vec<&'static str>) {
    match page {
        0 => (
            tr::scrolling_capture::guide_select_title(),
            vec![tr::scrolling_capture::guide_select_body()],
        ),
        1 => (
            tr::scrolling_capture::guide_direction_title(),
            vec![tr::scrolling_capture::guide_direction_body()],
        ),
        2 => (
            tr::scrolling_capture::scroll_slowly(),
            vec![tr::scrolling_capture::guide_preview_body()],
        ),
        _ => (
            tr::scrolling_capture::guide_trouble_title(),
            vec![
                tr::scrolling_capture::guide_trouble_body(),
                tr::scrolling_capture::guide_trouble_animation(),
                tr::scrolling_capture::guide_trouble_straight(),
                tr::scrolling_capture::guide_trouble_fast(),
            ],
        ),
    }
}

impl Render for Guide {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, lines) = guide_page(self.page);
        let last = self.page + 1 == GUIDE_PAGES;
        let mut body = div().w_full().flex().flex_col().gap(px(10.));
        for (index, line) in lines.into_iter().enumerate() {
            let bullet = self.page + 1 == GUIDE_PAGES && index > 0;
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.))
                    .text_size(px(15.))
                    .line_height(px(22.))
                    .text_color(gpui::hsla(0., 0., 0.32, 1.))
                    .when(bullet, |this| this.child(div().flex_none().child("•")))
                    .child(div().flex_1().min_w_0().child(line)),
            );
        }
        let dots = div()
            .flex()
            .gap(px(6.))
            .children((0..GUIDE_PAGES).map(|page| {
                div().size(px(7.)).rounded_full().bg(if page == self.page {
                    gpui::hsla(0.6, 0.9, 0.55, 1.)
                } else {
                    gpui::hsla(0., 0., 0.82, 1.)
                })
            }));
        let next = div()
            .id("scrolling-capture-guide-next")
            .h(px(32.))
            .px(px(16.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(gpui::hsla(0.6, 0.9, 0.55, 1.))
            .hover(|style| style.bg(gpui::hsla(0.6, 0.9, 0.48, 1.)))
            .cursor_pointer()
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(gpui::white())
            .child(if last {
                tr::scrolling_capture::start_capturing()
            } else {
                tr::scrolling_capture::next()
            })
            .on_click(cx.listener(|this, _, _, cx| this.advance(cx)));
        let close = div()
            .id("scrolling-capture-guide-close")
            .absolute()
            .top(px(14.))
            .right(px(14.))
            .size(px(24.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| style.bg(gpui::hsla(0., 0., 0.92, 1.)))
            .cursor_pointer()
            .child(
                svg()
                    .path("icons/x.svg")
                    .size(px(12.))
                    .text_color(gpui::hsla(0., 0., 0.4, 1.)),
            )
            .on_click(|_, _, cx| cx.defer(close_guide));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(36.))
            .rounded(px(14.))
            .bg(gpui::hsla(0., 0., 1., 1.))
            .border_1()
            .border_color(gpui::hsla(0., 0., 0., 0.08))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::hsla(0., 0., 0.08, 1.))
                            .child(title),
                    )
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(dots)
                    .child(next),
            )
            .child(close)
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// `CAP_GPUI_AUTO_SCROLLING=x,y,width,height[,auto][,done=SECONDS]`: steps
/// through the guide if it shows, takes that area of the primary display as
/// if it were drawn (the picker drops synthetic drags), presses Start
/// Capture, optionally Auto-Scroll, and Done after the given time.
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
        for _ in 0..GUIDE_PAGES {
            wait(1200).await;
            cx.update(|cx| {
                if let Some(guide) = cx.try_global::<GuideWindow>().map(|g| g.0) {
                    guide.update(cx, |guide, _, cx| guide.advance(cx)).ok();
                }
            });
        }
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
        wait(1500).await;
        cx.update(|cx| with_session(cx, |session, cx| session.start_capture(cx)));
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
    fn the_bar_sits_under_the_selection_then_above_then_inside() {
        let middle = rect(300., 100., 600., 500.);
        let bar = bar_frame(DISPLAY, middle);
        assert_eq!(bar.y, middle.bottom() + BAR_GAP as f64);
        assert_eq!(bar.width, middle.width);
        assert_eq!(bar.x, middle.x);

        let low = rect(300., 300., 600., 560.);
        let bar = bar_frame(DISPLAY, low);
        assert_eq!(bar.bottom(), low.y - BAR_GAP as f64);

        let full = rect(0., 0., 1440., 900.);
        let bar = bar_frame(DISPLAY, full);
        assert!(bar.y > 0. && bar.bottom() < 900.);
    }

    #[test]
    fn a_narrow_selection_still_gets_a_full_bar_on_the_display() {
        let narrow = rect(1380., 100., 50., 300.);
        let bar = bar_frame(DISPLAY, narrow);
        assert_eq!(bar.width, BAR_MIN_WIDTH as f64);
        assert!(bar.right() <= DISPLAY.width - 4.);
        let left = rect(0., 100., 60., 300.);
        assert!(bar_frame(DISPLAY, left).x >= 4.);
    }

    #[test]
    fn the_preview_goes_right_then_left_then_nowhere() {
        let (frame, side) = preview_frame(DISPLAY, rect(300., 100., 400., 600.)).unwrap();
        assert_eq!(side, Side::Right);
        assert_eq!(frame.x, 700. + PREVIEW_GAP_RIGHT as f64);
        assert_eq!(frame.bottom(), 700.);

        let (frame, side) = preview_frame(DISPLAY, rect(1000., 100., 400., 600.)).unwrap();
        assert_eq!(side, Side::Left);
        assert_eq!(frame.right(), 1000. - PREVIEW_GAP_LEFT as f64);

        assert!(preview_frame(DISPLAY, rect(100., 100., 1300., 600.)).is_none());
    }

    #[test]
    fn the_preview_is_never_shorter_than_its_minimum() {
        let (frame, _) = preview_frame(DISPLAY, rect(500., 400., 400., 40.)).unwrap();
        assert_eq!(frame.height, PREVIEW_MIN_HEIGHT as f64);
        assert!(frame.y >= 4.);
    }

    #[test]
    fn the_indicator_sits_between_the_selection_and_the_preview() {
        let selection = rect(300., 100., 400., 600.);
        let indicator = indicator_frame(DISPLAY, selection).unwrap();
        let (preview, _) = preview_frame(DISPLAY, selection).unwrap();
        assert!(indicator.x > selection.right());
        assert!(indicator.right() < preview.x);
        assert_eq!(indicator.y + indicator.height / 2., 400.);
        assert!(indicator_frame(DISPLAY, rect(1000., 100., 440., 600.)).is_none());
    }

    #[test]
    fn panels_never_cover_the_selection() {
        for selection in [
            rect(500., 100., 400., 600.),
            rect(40., 60., 400., 700.),
            rect(300., 300., 600., 560.),
            rect(200., 5., 900., 800.),
        ] {
            let bar = bar_frame(DISPLAY, selection);
            if selection.height < DISPLAY.height - 2. * (BAR_HEIGHT + BAR_GAP) as f64 - 8. {
                assert!(!overlaps(bar, selection), "{selection:?} {bar:?}");
            }
            if let Some((preview, _)) = preview_frame(DISPLAY, selection) {
                assert!(!overlaps(preview, selection), "{selection:?} {preview:?}");
            }
            if let Some(indicator) = indicator_frame(DISPLAY, selection) {
                assert!(!overlaps(indicator, selection), "{selection:?}");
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
        assert_eq!(
            status(capturing, Snapshot::default(), false, false),
            Status::ScrollSlowly
        );
        assert_eq!(
            status(Phase::Ready, Snapshot::default(), false, false),
            Status::Quiet
        );
        assert_eq!(status(capturing, quiet, false, false), Status::Quiet);
        let outside = Snapshot {
            cursor_outside: true,
            ..quiet
        };
        assert_eq!(
            status(capturing, outside, true, false),
            Status::MoveCursorHere
        );
        assert_eq!(status(capturing, outside, false, false), Status::Quiet);
        let large = Snapshot {
            lines: LARGE_LINES,
            ..outside
        };
        assert_eq!(status(capturing, large, true, false), Status::VeryLarge);
        let fast = Snapshot {
            slow_down: true,
            ..large
        };
        assert_eq!(status(capturing, fast, true, false), Status::SlowDown);
        assert_eq!(status(capturing, fast, true, true), Status::NeedsPermission);
        let full = Snapshot { full: true, ..fast };
        assert_eq!(status(capturing, full, true, true), Status::Full);
        assert!(Status::SlowDown.warns());
        assert!(!Status::ScrollSlowly.warns());
        assert_eq!(Status::Quiet.text(), None);
    }

    #[test]
    fn auto_scroll_is_offered_until_a_manual_scroll() {
        let shown = |phase, auto, used, moved| shows_auto_chip(phase, auto, used, moved);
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
    fn every_guide_page_has_a_title_and_text() {
        for page in 0..GUIDE_PAGES {
            let (title, lines) = guide_page(page);
            assert!(!title.is_empty());
            assert!(!lines.is_empty() && lines.iter().all(|line| !line.is_empty()));
        }
        assert_eq!(guide_page(GUIDE_PAGES - 1).1.len(), 4);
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
        assert_eq!(tr::scrolling_capture::start_capture(), "Start Capture");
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
        assert_eq!(
            tr::scrolling_capture::guide_select_title(),
            "How to select an area?"
        );
        assert_eq!(tr::scrolling_capture::start_capturing(), "Start capturing");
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
