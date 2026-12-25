use super::frame_accounting::{CaptureGapCounter, FrameLossCarry, ScreenFrameAccounting};
use super::window_presence::{self, Picture, WindowGate, WindowSighting, WindowWatch};
use super::*;
use crate::{
    ChannelAudioSourceConfig,
    output_pipeline::{
        self, AudioFrame, ChannelAudioSource, ChannelVideoSource, ChannelVideoSourceConfig,
        SetupCtx,
    },
};
use anyhow::{Context, anyhow};
use cap_timestamp::Timestamp;
use cidre::*;
use futures::{FutureExt as _, channel::mpsc, future::BoxFuture};
use std::{
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{self, AtomicBool, AtomicU32, AtomicU64},
    },
    time::{Duration, Instant},
};
use tokio::{select, sync::broadcast};
use tokio_util::{
    future::FutureExt as _,
    sync::{CancellationToken, DropGuard},
};
use tracing::{debug, error, info, warn};

mod hidden_sink;

const MAX_CAPTURE_RESTARTS: u32 = 3;
const RESTART_DELAY: Duration = Duration::from_secs(2);
// Each check is a WindowServer round trip that measured several percent of an
// Instant recording's CPU at 100 ms, so a still window is checked less often and
// the fast interval only runs while the window is changing.
const WINDOW_FOLLOW_INTERVAL: Duration = Duration::from_millis(100);
const WINDOW_FOLLOW_IDLE_INTERVAL: Duration = Duration::from_millis(500);
const WINDOW_FOLLOW_ACTIVE_FOR: Duration = Duration::from_secs(2);
const WINDOW_WATCH_INTERVAL: Duration = Duration::from_secs(1);
const WINDOW_GONE_CHECKS: u32 = 2;
// How often a window excluded to leave out a hidden audio sink's app is
// checked; once it is shown, the exclusion moves so the video stays complete.
const HIDDEN_SINK_WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// How long a stream stop waits for ScreenCaptureKit to acknowledge it. An
/// acknowledgement normally takes tens of milliseconds. Together with
/// [`STREAM_RELEASE_LIMIT`] this has to fit in `MIXER_STOP_TIMEOUT`, which is
/// all the audio sources of an Instant recording with a microphone get.
const STREAM_STOP_ACK_LIMIT: Duration = Duration::from_millis(750);
/// How long freeing a stream whose stop was not acknowledged may take.
const STREAM_RELEASE_LIMIT: Duration = Duration::from_secs(1);
const STREAM_RELEASE_THREAD: &str = "cap-capture-stream-release";

/// The window server still lists a minimized, hidden or off-Space window; only
/// a closed window (or one whose app quit) disappears.
fn recorded_window_exists(window: &WindowId) -> bool {
    Window::from_id_direct(window).is_some_and(|window| window.owner_name().is_some())
}

// The display filter is what hides excluded windows, so an excluded selection must stay on
// the display-crop path instead of being captured on its own.
fn capturable_window<'a>(
    config: &'a Config,
    excluded_windows: &[WindowId],
    capture_phase: &'static str,
) -> Option<&'a WindowId> {
    let window_id = config.window.as_ref()?;

    if excluded_windows.contains(window_id) {
        warn!(
            %window_id,
            capture_phase,
            "Capture window is excluded from recordings, using display crop with exclusions"
        );
        return None;
    }

    Some(window_id)
}

/// Only a stream with a window filter loses its source when the window closes.
/// An excluded window is recorded as a display crop, which keeps capturing.
fn window_to_watch(config: &Config, excluded_windows: &[WindowId]) -> Option<WindowId> {
    capturable_window(config, excluded_windows, "watch").cloned()
}

/// A closing window fades out over about a quarter of a second, still
/// shown. Below this share of its usual alpha nothing of it can be seen.
const FADED_OUT_ALPHA: f64 = 0.1;

/// Below this share of its usual alpha a window counts as in a fade for as
/// long as its alpha keeps moving from one check to the next: falling as it
/// closes, rising as it comes back. A window that dims and stays is shown
/// again at the check after it stopped.
const FADING_ALPHA: f64 = 0.9;

/// The two ways a window's alpha is read can round it differently.
const SAME_ALPHA: f64 = 0.001;

/// A window being minimized shrinks toward the Dock, still shown. Below this
/// share of its usual area it is on its way there.
const MINIMIZING_AREA: f64 = 0.25;

/// The listing costs a description the window server builds for every call,
/// so it is asked on one check in this many. The checks between read only
/// whether the window is shown and its alpha.
const LISTING_EVERY: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
enum WindowReading {
    Listed(scap_targets::platform::WindowListing),
    ShownAt(f64),
}

/// The reading for one check. `shown_alpha` is the cheap read and can only
/// speak for a window that is shown; whenever it cannot, and on one check
/// in [`LISTING_EVERY`], `listing` is asked.
fn read_window(
    checks: &mut u32,
    shown_alpha: impl Fn() -> Option<f64>,
    listing: impl Fn() -> Option<scap_targets::platform::WindowListing>,
) -> Option<WindowReading> {
    let check = *checks;
    *checks = check.wrapping_add(1);
    if check % LISTING_EVERY != 0
        && let Some(alpha) = shown_alpha()
    {
        return Some(WindowReading::ShownAt(alpha));
    }
    listing().map(WindowReading::Listed)
}

#[derive(Clone, Copy)]
struct WatchedWindow {
    window: scap_targets::WindowImpl,
    owner_pid: Option<i32>,
    /// Its usual alpha: `None` until a window not shown at the start has kept
    /// one from one check to the next.
    alpha: Option<f64>,
    last_alpha: f64,
    /// Its size at rest: the last size it kept from one check to the next.
    area: f64,
    last_area: f64,
    /// It was last shown shrinking toward the Dock. The window server lists
    /// a minimized window exactly as one its app closed and kept.
    minimizing: bool,
    checks: u32,
}

impl WatchedWindow {
    fn of(window: scap_targets::WindowImpl) -> Self {
        use scap_targets::platform::WindowListing;

        let (alpha, area) = match window.listing() {
            Some(WindowListing::Shown { alpha, area }) => (Some(alpha), area),
            _ => (None, 0.0),
        };
        Self {
            window,
            owner_pid: window.owner_pid(),
            alpha,
            last_alpha: alpha.unwrap_or(0.0),
            area,
            last_area: area,
            minimizing: false,
            checks: 1,
        }
    }

    fn sighting(&mut self, away: bool) -> Option<WindowSighting> {
        use scap_targets::platform::{WindowListing, app_is_hidden};

        let window = self.window;
        let reading = read_window(
            &mut self.checks,
            || window.shown_alpha(),
            || window.listing(),
        )?;
        let listing = match reading {
            WindowReading::Listed(listing) => listing,
            WindowReading::ShownAt(alpha) => WindowListing::Shown {
                alpha,
                area: self.last_area,
            },
        };
        let mut shown = WindowSighting::Present;
        if let WindowListing::Shown { alpha, area } = listing {
            // Only a listing reads the size the window is shown at.
            if matches!(reading, WindowReading::Listed(_)) {
                self.minimizing = minimizing(&mut self.area, &mut self.last_area, area);
            }
            self.alpha = usual_alpha(self.alpha, self.last_alpha, alpha);
            shown = shown_at(self.alpha.unwrap_or(1.0), self.last_alpha, alpha);
            self.last_alpha = alpha;
        }
        // Only a window that is not shown is asked about further: these are
        // more calls, and a shown window is checked many times a second.
        let not_shown = listing == WindowListing::NotShown;
        let put_away = not_shown && (self.minimizing || self.owner_pid.is_some_and(app_is_hidden));
        let space = (not_shown && !put_away && !away)
            .then(|| self.window.space())
            .flatten();
        window_sighting(listing, shown, put_away, away, space)
    }
}

/// Whether a window shown at `area` is shrinking toward the Dock. A window
/// resized comes to rest at its new size, which then counts as usual; one on
/// its way to the Dock has a new size at every check.
fn minimizing(usual: &mut f64, last: &mut f64, area: f64) -> bool {
    if area == *last {
        *usual = area;
    }
    *last = area;
    area < *usual * MINIMIZING_AREA
}

/// Watching can start on a window still fading in, so a higher alpha counts
/// as the usual one.
fn usual_alpha(usual: Option<f64>, last: f64, alpha: f64) -> Option<f64> {
    match usual {
        Some(usual) => Some(usual.max(alpha)),
        None => (alpha > 0.0 && (alpha - last).abs() <= SAME_ALPHA).then_some(alpha),
    }
}

fn shown_at(usual: f64, last: f64, alpha: f64) -> WindowSighting {
    if alpha < usual * FADED_OUT_ALPHA {
        WindowSighting::PutAway
    } else if alpha < usual * FADING_ALPHA && (alpha - last).abs() > SAME_ALPHA {
        WindowSighting::Fading
    } else {
        WindowSighting::Present
    }
}

/// `space` is `None` when the window server does not say which Space a
/// window that is not shown is on. That is no answer, and changes nothing.
/// A window on a Space that is not showing is there, for all that can be
/// told, unless it was `away` already: one that went away and is still not
/// shown has not come back, whatever Space is showing.
fn window_sighting(
    listing: scap_targets::platform::WindowListing,
    shown: WindowSighting,
    put_away: bool,
    away: bool,
    space: Option<scap_targets::platform::WindowSpace>,
) -> Option<WindowSighting> {
    use scap_targets::platform::{WindowListing, WindowSpace};

    Some(match listing {
        WindowListing::Closed => WindowSighting::Closed,
        WindowListing::Shown { .. } => shown,
        WindowListing::NotShown if put_away => WindowSighting::PutAway,
        WindowListing::NotShown if away => WindowSighting::Unshown,
        WindowListing::NotShown => match space? {
            WindowSpace::Showing => WindowSighting::Unshown,
            WindowSpace::Elsewhere | WindowSpace::Between => WindowSighting::Present,
        },
    })
}

/// Whether a window is gone for good. The list the Focused watcher asks
/// leaves out a minimized or hidden window too, and those have not closed.
fn window_is_gone(window: &WindowId) -> bool {
    scap_targets::Window::from_id_direct(window).and_then(|window| window.raw_handle().listing())
        == Some(scap_targets::platform::WindowListing::Closed)
}

struct BlackFrame {
    pixel_buf: arc::R<cv::PixelBuf>,
    format_desc: arc::R<cm::VideoFormatDesc>,
}

// Written once, then only read.
unsafe impl Send for BlackFrame {}
unsafe impl Sync for BlackFrame {}

impl BlackFrame {
    fn new(width: usize, height: usize) -> Option<Self> {
        let mut pixel_buf = create_pixel_buffer_pool(width, height, 1)?
            .pixel_buf()
            .ok()?;
        let flags = cv::pixel_buffer::LockFlags::DEFAULT;
        unsafe {
            pixel_buf.lock_base_addr(flags).result().ok()?;
            // Video-range black for the two planes of a 420v buffer.
            for (plane, value) in [(0, 16u8), (1, 128u8)] {
                ptr::write_bytes(
                    pixel_buf.plane_base_address(plane).cast_mut(),
                    value,
                    pixel_buf.plane_bytes_per_row(plane) * pixel_buf.plane_height(plane),
                );
            }
            pixel_buf.unlock_lock_base_addr(flags).result().ok()?;
        }
        let format_desc = cm::VideoFormatDesc::with_image_buf(&pixel_buf).ok()?;
        Some(Self {
            pixel_buf,
            format_desc,
        })
    }

    fn at(&self, pts: cm::Time) -> Option<arc::R<cm::SampleBuf>> {
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::invalid(),
            pts,
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(
            &self.pixel_buf,
            true,
            None,
            ptr::null(),
            &self.format_desc,
            &timing,
        )
        .ok()
    }
}

/// How long after the window was last found away the picture comes back. A
/// frame captured sooner can still be of what was behind the window. It is a
/// little under one check, so the check that finds the window back is past it.
const RETURN_MARGIN: Duration = Duration::from_millis(40);

/// How late capture may deliver the window coming back before the last frame
/// held is taken for it. On a still screen no other frame follows.
const LATE_FRAME: Duration = Duration::from_millis(100);

/// A window recorded as a region of its display. While the window is closed
/// or put away the region shows whatever is behind it, so black frames are
/// recorded in place of the captured ones.
struct RegionWindow {
    window: WatchedWindow,
    frame_size: (usize, usize),
    gate: Arc<WindowGate>,
    black: std::sync::OnceLock<Option<BlackFrame>>,
    /// The host time, in seconds, of the last check that found the window
    /// away, and the time from which captured frames are recorded again.
    last_away: AtomicU64,
    screen_from: AtomicU64,
    held_from: AtomicU64,
    /// The host clock ticks of the newest frame recorded. The watcher stamps
    /// its frames with the time it records them, and one captured before that
    /// can arrive after.
    last_stamp: AtomicU64,
    frame_interval: Duration,
    held_back: Mutex<Option<arc::R<cm::SampleBuf>>>,
    holding: AtomicBool,
}

impl RegionWindow {
    /// An excluded window is not in the picture, so its region is left as it
    /// is. Nobody watched the window during a pause, and one put away then
    /// looks like one on another Space, so a window that is not shown at the
    /// start counts as away until it is.
    fn new(config: &Config, excluded_windows: &[WindowId], video_info: &VideoInfo) -> Option<Self> {
        let window_id = config
            .region_window
            .as_ref()
            .filter(|window| !excluded_windows.contains(window))?;
        let mut window =
            WatchedWindow::of(*scap_targets::Window::from_id_direct(window_id)?.raw_handle());
        Some(Self::watching(
            window,
            WindowGate::starting(window.sighting(true)),
            (video_info.width as usize, video_info.height as usize),
            Duration::from_secs(1) / config.fps.max(1),
        ))
    }

    fn watching(
        window: WatchedWindow,
        gate: WindowGate,
        frame_size: (usize, usize),
        frame_interval: Duration,
    ) -> Self {
        Self {
            window,
            frame_size,
            gate: Arc::new(gate),
            black: std::sync::OnceLock::new(),
            last_away: AtomicU64::new(0),
            screen_from: AtomicU64::new(0),
            held_from: AtomicU64::new(0),
            last_stamp: AtomicU64::new(0),
            frame_interval,
            held_back: Mutex::new(None),
            holding: AtomicBool::new(false),
        }
    }

    fn black(&self) -> Option<&BlackFrame> {
        self.black
            .get_or_init(|| BlackFrame::new(self.frame_size.0, self.frame_size.1))
            .as_ref()
    }

    fn stamp(&self, host_ticks: u64) -> u64 {
        let last = self
            .last_stamp
            .fetch_max(host_ticks, atomic::Ordering::AcqRel);
        if host_ticks > last {
            host_ticks
        } else {
            self.last_stamp.fetch_add(1, atomic::Ordering::AcqRel) + 1
        }
    }

    fn stamped(&self, host_ticks: u64) -> Timestamp {
        Timestamp::MachAbsoluteTime(cap_timestamp::MachAbsoluteTimestamp::new(
            self.stamp(host_ticks),
        ))
    }

    fn secs(of: &AtomicU64) -> f64 {
        f64::from_bits(of.load(atomic::Ordering::Acquire))
    }

    /// The window is away, and the check at `host_secs` may find it back:
    /// captured frames are then recorded a margin after that check, and a
    /// frame held a frame interval later, by when capture has delivered the
    /// window coming back. Set before the check, because the gate opens
    /// within it.
    fn checking_at(&self, host_secs: f64) {
        self.screen_from.store(
            (host_secs + RETURN_MARGIN.as_secs_f64()).to_bits(),
            atomic::Ordering::Release,
        );
        self.held_from.store(
            (host_secs + (self.frame_interval + LATE_FRAME).as_secs_f64()).to_bits(),
            atomic::Ordering::Release,
        );
    }

    /// The check at `host_secs` found the window away. One that comes back
    /// before the next check can have its only frame captured in between.
    fn away_at(&self, host_secs: f64) {
        self.last_away
            .store(host_secs.to_bits(), atomic::Ordering::Release);
    }

    /// What to record for a captured frame: the frame, or a black one while
    /// the window is away and for a margin after, with the frame held for
    /// [`Self::show_held`]. `None` while the picture is held, and when no
    /// black frame could be made: the frame is then dropped, never shown.
    fn frame(&self, sample_buf: arc::R<cm::SampleBuf>) -> Option<arc::R<cm::SampleBuf>> {
        let pts = sample_buf.pts();
        let picture = self.gate.frame();
        if picture == Picture::Screen && pts.as_secs() >= Self::secs(&self.screen_from) {
            if self.holding.load(atomic::Ordering::Acquire)
                && let Ok(mut held_back) = self.held_back.lock()
            {
                *held_back = None;
                self.holding.store(false, atomic::Ordering::Release);
            }
            return Some(sample_buf);
        }
        let black = (picture != Picture::Held)
            .then(|| self.black()?.at(pts))
            .flatten();
        if let Ok(mut held_back) = self.held_back.lock() {
            *held_back = Some(sample_buf);
            self.holding.store(true, atomic::Ordering::Release);
        }
        black
    }

    /// Records a black frame now: capture only delivers a frame when the
    /// screen changes. False when the pipeline had no room for it; the
    /// watcher then tries again.
    fn record_black(&self, video_tx: &flume::Sender<VideoFrame>) -> bool {
        let Some(black) = self.black() else {
            return true;
        };
        let now = self.stamp(cidre::mach::abs_time());
        black
            .at(cm::Clock::make_host_time_from_sys_units(now))
            .is_none_or(|sample_buf| record_now(sample_buf, now, video_tx).is_ok())
    }

    /// The window is back and the margin is over at `host_secs`: records the
    /// frame held, which is what the screen shows if nothing on it has
    /// changed since. One captured before the window was last found away
    /// shows what was behind it, and is let go.
    fn show_held(&self, host_secs: f64, video_tx: &flume::Sender<VideoFrame>) {
        if self.gate.frame() != Picture::Screen
            || host_secs < Self::secs(&self.held_from)
            || !self.holding.load(atomic::Ordering::Acquire)
        {
            return;
        }
        let Ok(mut held_back) = self.held_back.lock() else {
            return;
        };
        self.holding.store(false, atomic::Ordering::Release);
        let Some(sample_buf) = held_back.take() else {
            return;
        };
        if sample_buf.pts().as_secs() < Self::secs(&self.last_away) {
            return;
        }
        // The picture is back, so a frame of it that arrives even later is
        // recorded as it is.
        self.screen_from.store(
            self.last_away.load(atomic::Ordering::Acquire),
            atomic::Ordering::Release,
        );
        let now = self.stamp(cidre::mach::abs_time());
        if let Err(sample_buf) = record_now(sample_buf, now, video_tx) {
            *held_back = Some(sample_buf);
            self.holding.store(true, atomic::Ordering::Release);
        }
    }
}

fn record_now(
    sample_buf: arc::R<cm::SampleBuf>,
    now: u64,
    video_tx: &flume::Sender<VideoFrame>,
) -> Result<(), arc::R<cm::SampleBuf>> {
    let frame = VideoFrame {
        sample_buf,
        timestamp: Timestamp::MachAbsoluteTime(cap_timestamp::MachAbsoluteTimestamp::new(now)),
        capture: None,
    };
    match video_tx.try_send(frame) {
        Ok(()) | Err(flume::TrySendError::Disconnected(_)) => Ok(()),
        Err(flume::TrySendError::Full(frame)) => Err(frame.sample_buf),
    }
}

fn window_content_filter(
    window_id: &WindowId,
    content: &sc::ShareableContent,
    capture_phase: &'static str,
) -> Option<arc::R<sc::ContentFilter>> {
    let Ok(native_id) = window_id.to_string().parse::<u32>() else {
        warn!(%window_id, capture_phase, "Capture window has an invalid native id");
        return None;
    };

    let windows = content.windows();
    let Some(window) = windows.iter().find(|window| window.id() == native_id) else {
        warn!(
            %window_id,
            capture_phase,
            "Capture window missing from ScreenCaptureKit shareable content"
        );
        return None;
    };

    Some(sc::ContentFilter::with_desktop_independent_window(window))
}

/// A single window at the display's full pixel density, filling the frame.
/// Left to themselves, window captures pick their resolution automatically,
/// which can read a Retina window at 1x and upscale it, and do not scale the
/// window to the output, leaving it in a corner of a larger frame.
fn configure_window_capture(settings: &mut sc::StreamCfg) {
    settings.set_scales_to_fit(true);
    // Both arrived in macOS 14; Cap runs from 12.3.
    if cidre::api::macos_available("14.0") {
        unsafe {
            settings.set_capture_resolution(sc::CaptureResolution::Best);
            settings.set_preserves_aspect_ratio(true);
        }
    }
}

fn stream_settings(
    config: &Config,
    video_info: &VideoInfo,
    system_audio: bool,
    captures_window: bool,
    crop_bounds: Option<super::CropBounds>,
) -> arc::R<sc::StreamCfg> {
    let max_queue_depth = get_max_queue_depth();
    let queue_depth = ((config.fps as f32 / 30.0 * 5.0).ceil() as isize).clamp(3, max_queue_depth);
    debug!(
        queue_depth,
        max_queue_depth,
        ?crop_bounds,
        "Screen capture queue depth"
    );

    let mut settings = scap_screencapturekit::StreamCfgBuilder::default()
        .with_width(video_info.width as usize)
        .with_height(video_info.height as usize)
        .with_fps(config.fps as f32)
        .with_shows_cursor(config.show_cursor)
        .with_captures_audio(system_audio)
        .with_queue_depth(queue_depth)
        .build();

    settings.set_pixel_format(cv::PixelFormat::_420V);
    settings.set_color_space_name(cg::color_space::names::srgb());
    if captures_window {
        configure_window_capture(&mut settings);
    }
    if let Some(crop_bounds) = crop_bounds {
        settings.set_src_rect(source_rect(captures_window, crop_bounds));
    }
    settings
}

/// What a window-only capture of `window` reads now: the whole window, sized
/// as the recording's own crop is when it starts. The window can be resized
/// while it is recorded, and a source rect left at its first size would cut
/// off whatever grew past it.
fn current_window_crop(window: &WindowId, scale: f64) -> Option<super::CropBounds> {
    let bounds = scap_targets::Window::from_id_direct(window)?
        .raw_handle()
        .logical_bounds()?;
    Some(super::even_pixel_crop(bounds, scale))
}

/// What the stream reads. A display capture crops to `crop_bounds` on the
/// display; a window capture reads the same size from the window's own
/// top-left corner, so Focus records every pixel a screen region would.
fn source_rect(captures_window: bool, crop_bounds: super::CropBounds) -> cg::Rect {
    let (x, y) = if captures_window {
        (0.0, 0.0)
    } else {
        (crop_bounds.position().x(), crop_bounds.position().y())
    };
    cg::Rect::new(
        x,
        y,
        crop_bounds.size().width(),
        crop_bounds.size().height(),
    )
}

fn is_desktop_icon_window(window: &sc::Window) -> bool {
    window.window_layer() == cg::WindowLevel::DESKTOP_ICON.0 as isize
        && window
            .owning_app()
            .is_some_and(|app| app.bundle_id().as_ref() == "com.apple.finder")
}

fn excluded_shareable_windows(
    excluded_windows: &[WindowId],
    hide_desktop_icons: bool,
    content: &sc::ShareableContent,
    capture_phase: &'static str,
) -> Vec<arc::R<sc::Window>> {
    if excluded_windows.is_empty() && !hide_desktop_icons {
        return Vec::new();
    }

    let windows = content.windows();
    let mut collected = Vec::new();
    for window_id in excluded_windows {
        let Ok(native_id) = window_id.to_string().parse::<u32>() else {
            warn!(%window_id, capture_phase, "Excluded window has an invalid native id");
            continue;
        };

        // New or protected panels can be absent from the CG on-screen list
        // while still belonging to the snapshot used to build this filter.
        if let Some(window) = windows.iter().find(|window| window.id() == native_id) {
            collected.push(window.retained());
        } else {
            warn!(
                %window_id,
                capture_phase,
                "Excluded window missing from ScreenCaptureKit shareable content"
            );
        }
    }

    if hide_desktop_icons {
        for window in windows.iter() {
            if is_desktop_icon_window(window)
                && !collected
                    .iter()
                    .any(|excluded| excluded.id() == window.id())
            {
                collected.push(window.retained());
            }
        }
    }

    info!(
        capture_phase,
        configured_excluded_windows = excluded_windows.len(),
        mapped_excluded_windows = collected.len(),
        "Mapped ScreenCaptureKit excluded windows"
    );
    collected
}

pub(crate) struct FrameScaler {
    session: arc::R<cidre::vt::PixelTransferSession>,
    pool: arc::R<cv::PixelBufPool>,
}

unsafe impl Send for FrameScaler {}

/// Buffers a frame copier keeps between frames. It allocates more while the
/// writer is behind and lets the extra ones age out afterwards.
const FRAME_COPY_POOL_MIN_BUFFERS: usize = 4;

impl FrameScaler {
    fn new(expected_width: usize, expected_height: usize) -> Option<Self> {
        Self::with_pool(
            expected_width,
            expected_height,
            get_pixel_buffer_pool_size(),
        )
    }

    /// Copies frames at their own size into a pool this process owns.
    pub(crate) fn copier(width: usize, height: usize) -> Option<Self> {
        Self::with_pool(width, height, FRAME_COPY_POOL_MIN_BUFFERS)
    }

    fn with_pool(width: usize, height: usize, min_buffers: usize) -> Option<Self> {
        let mut session = cidre::vt::PixelTransferSession::new().ok()?;
        session.set_scaling_letter_box().ok()?;
        session.set_realtime(true).ok()?;
        let pool = create_pixel_buffer_pool(width, height, min_buffers)?;

        Some(Self { session, pool })
    }

    pub(crate) fn scale_frame(
        &self,
        src_sample_buf: &cm::SampleBuf,
    ) -> Option<arc::R<cm::SampleBuf>> {
        let src_image_buf = src_sample_buf.image_buf()?;
        let dst_buf = self.pool.pixel_buf().ok()?;

        self.session.transfer(src_image_buf, &dst_buf).ok()?;

        let format_desc = cm::VideoFormatDesc::with_image_buf(&dst_buf).ok()?;
        let timing = src_sample_buf.timing_info(0).ok()?;

        cm::SampleBuf::with_image_buf(&dst_buf, true, None, ptr::null(), &format_desc, &timing).ok()
    }
}

fn get_pixel_buffer_pool_size() -> usize {
    std::env::var("CAP_PIXEL_BUFFER_POOL_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
}

fn create_pixel_buffer_pool(
    width: usize,
    height: usize,
    min_count: usize,
) -> Option<arc::R<cv::PixelBufPool>> {
    let min_count_num = cf::Number::from_usize(min_count);
    let width_num = cf::Number::from_usize(width);
    let height_num = cf::Number::from_usize(height);
    let io_props = cf::Dictionary::new();

    let pool_attr_keys: [&cf::Type; 1] =
        [cv::pixel_buffer_pool::keys::minimum_buffer_count().as_ref()];
    let pool_attr_values: [&cf::Type; 1] = [min_count_num.as_ref()];
    let pool_attrs = cf::Dictionary::with_keys_values(&pool_attr_keys, &pool_attr_values)?;

    let pixel_buf_attr_keys: [&cf::Type; 5] = [
        cv::pixel_buffer::keys::pixel_format().as_ref(),
        cv::pixel_buffer::keys::width().as_ref(),
        cv::pixel_buffer::keys::height().as_ref(),
        cv::pixel_buffer::keys::io_surf_props().as_ref(),
        cv::pixel_buffer::keys::metal_compatibility().as_ref(),
    ];
    let pixel_buf_attr_values: [&cf::Type; 5] = [
        cv::PixelFormat::_420V.to_cf_number().as_ref(),
        width_num.as_ref(),
        height_num.as_ref(),
        io_props.as_ref(),
        cf::Boolean::value_true().as_ref(),
    ];
    let pixel_buf_attrs =
        cf::Dictionary::with_keys_values(&pixel_buf_attr_keys, &pixel_buf_attr_values)?;

    debug!(min_count, width, height, "Pixel buffer pool initialized");
    cv::PixelBufPool::new(Some(pool_attrs.as_ref()), Some(pixel_buf_attrs.as_ref())).ok()
}

fn get_screen_buffer_size() -> usize {
    std::env::var("CAP_SCREEN_BUFFER_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15)
}

fn get_max_queue_depth() -> isize {
    std::env::var("CAP_MAX_QUEUE_DEPTH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8)
}

#[derive(Debug)]
pub struct CMSampleBufferCapture;

impl ScreenCaptureFormat for CMSampleBufferCapture {
    type VideoFormat = cidre::arc::R<cidre::cm::SampleBuf>;

    fn pixel_format() -> ffmpeg::format::Pixel {
        ffmpeg::format::Pixel::NV12
    }

    fn audio_info() -> AudioInfo {
        AudioInfo::new(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            48_000,
            2,
        )
        .expect("static F32/48kHz/stereo audio config")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("NoDisplay: Id '{0}'")]
    NoDisplay(DisplayId),
    #[error("AsContentFilter")]
    AsContentFilter,
    /// A window-only capture whose window is gone. A display crop would
    /// record whatever now covers the window's rectangle.
    #[error("WindowGone: Id '{0}'")]
    WindowGone(WindowId),
}

#[derive(Clone, Copy)]
pub struct ScreenCaptureReceipt {
    pub(crate) loss: FrameLossCarry,
    callback_age: Option<Duration>,
}

pub struct VideoFrame {
    pub sample_buf: arc::R<cm::SampleBuf>,
    pub timestamp: Timestamp,
    pub capture: Option<ScreenCaptureReceipt>,
}

impl output_pipeline::VideoFrame for VideoFrame {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    fn screen_callback_age(&self) -> Option<Duration> {
        self.capture?.callback_age
    }

    fn duplicate(&self) -> Option<Self> {
        Some(Self {
            sample_buf: self.sample_buf.clone(),
            timestamp: self.timestamp,
            capture: None,
        })
    }
}

struct CaptureLossTracker {
    last_display_time: Option<u64>,
    gaps: CaptureGapCounter,
    display: Display,
    accounting: Arc<ScreenFrameAccounting>,
    tick_numer: u64,
    tick_denom: u64,
}

impl CaptureLossTracker {
    fn new(fps: u32, display: Display, accounting: Arc<ScreenFrameAccounting>) -> Self {
        let timebase = cidre::mach::TimeBaseInfo::new();
        Self {
            last_display_time: None,
            gaps: CaptureGapCounter::for_display(fps, display.raw_handle().refresh_rate()),
            display,
            accounting,
            tick_numer: u64::from(timebase.numer.max(1)),
            tick_denom: u64::from(timebase.denom.max(1)),
        }
    }

    fn status(&mut self, frame: &scap_screencapturekit::VideoFrame) {
        self.last_display_time = None;
        self.skipped_before(frame.info(), false);
    }

    fn frame(
        &mut self,
        frame: &scap_screencapturekit::VideoFrame,
        pts: u64,
    ) -> ScreenCaptureReceipt {
        let now = cidre::mach::abs_time();
        let info = frame.info();
        let callback_age = Self::callback_age(
            &mut self.last_display_time,
            info,
            pts,
            now,
            self.tick_numer,
            self.tick_denom,
        );
        ScreenCaptureReceipt {
            loss: FrameLossCarry {
                capture_skipped: self.skipped_before(info, true),
            },
            callback_age,
        }
    }

    fn callback_age(
        last_display_time: &mut Option<u64>,
        info: scap_screencapturekit::ScreenFrameInfo,
        pts: u64,
        now: u64,
        numer: u64,
        denom: u64,
    ) -> Option<Duration> {
        const CLOCK_AGREEMENT_NS: u64 = 1_000;
        let previous = last_display_time.take();
        let display = info.display_time?;
        if info.status != Some(sc::FrameStatus::Complete)
            || pts == 0
            || pts > now
            || display == 0
            || display > now
            || pts.abs_diff(display).checked_mul(numer)? > CLOCK_AGREEMENT_NS * denom
        {
            return None;
        }
        if previous.is_some_and(|prior| display <= prior) {
            return None;
        }
        *last_display_time = Some(display);
        previous?;
        let age = now.checked_sub(pts.min(display))?.checked_mul(numer)? / denom;
        Some(Duration::from_nanos(age))
    }

    fn display_gap(
        accounting: &ScreenFrameAccounting,
        gaps: &mut CaptureGapCounter,
        display_time_ns: u64,
        refresh_hz: impl FnOnce() -> f64,
    ) -> u64 {
        // A refresh check can round-trip to WindowServer on the serial capture queue.
        // Only the attached Studio muxer and the debug log consume these counts.
        if !accounting.is_attached() && !tracing::event_enabled!(tracing::Level::DEBUG) {
            gaps.interrupted();
            return 0;
        }
        gaps.complete_on_display(display_time_ns, refresh_hz)
    }

    fn skipped_before(
        &mut self,
        info: scap_screencapturekit::ScreenFrameInfo,
        has_image: bool,
    ) -> u64 {
        match (info.status, info.display_time) {
            (Some(sc::FrameStatus::Complete), Some(ticks)) if has_image => {
                let display_time_ns = ticks.saturating_mul(self.tick_numer) / self.tick_denom;
                let display = self.display;
                let skipped =
                    Self::display_gap(&self.accounting, &mut self.gaps, display_time_ns, || {
                        display.raw_handle().refresh_rate()
                    });
                if skipped > 0 {
                    debug!(
                        display_time_ns,
                        skipped, "Screen capture skipped display frames"
                    );
                }
                skipped
            }
            (Some(sc::FrameStatus::Idle), _) => {
                self.gaps.idle();
                0
            }
            _ => {
                self.gaps.interrupted();
                0
            }
        }
    }

    fn dropped(&self, carry: FrameLossCarry) {
        self.accounting.record_callback_dropped(carry);
    }
}

impl ScreenCaptureConfig<CMSampleBufferCapture> {
    pub async fn to_sources(
        &self,
    ) -> anyhow::Result<(VideoSourceConfig, Option<SystemAudioSourceConfig>)> {
        let (error_tx, error_rx) = broadcast::channel(1);
        let buffer_size = get_screen_buffer_size();
        debug!(buffer_size = buffer_size, "Screen capture buffer size");
        let (video_tx, video_rx) = flume::bounded(buffer_size);
        let drop_counter: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let (mut audio_tx, audio_rx) = if self.system_audio {
            let (tx, rx) = mpsc::channel(128);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let system_audio_drop_counter: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let system_audio_frame_counter: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));

        let display = Display::from_id(&self.config.display)
            .ok_or_else(|| SourceError::NoDisplay(self.config.display.clone()))?;

        let window_filter = capturable_window(&self.config, &self.excluded_windows, "initial")
            .map(|id| {
                window_content_filter(id, &self.shareable_content, "initial")
                    .ok_or_else(|| SourceError::WindowGone(id.clone()))
            })
            .transpose()?;
        let captures_window = window_filter.is_some();
        let region_window = (!captures_window)
            .then(|| RegionWindow::new(&self.config, &self.excluded_windows, &self.video_info))
            .flatten()
            .map(Arc::new);

        let mut hidden_sink = HiddenSinkExclusion::default();
        let content_filter = match window_filter {
            Some(filter) => filter,
            None => {
                let mut excluded_sc_windows = excluded_shareable_windows(
                    &self.excluded_windows,
                    self.hide_desktop_icons,
                    &self.shareable_content,
                    "initial",
                );
                if self.system_audio && self.leave_out_hidden_sinks {
                    let writers = hidden_sink::writers();
                    let windows =
                        hidden_sink::off_screen_windows(&self.shareable_content, &writers, true);
                    hidden_sink = HiddenSinkExclusion::new(writers, &windows);
                    if !windows.is_empty() {
                        hidden_sink.fallback = display
                            .raw_handle()
                            .as_content_filter_excluding_windows(
                                self.shareable_content.clone(),
                                excluded_sc_windows.clone(),
                            )
                            .map(FallbackFilter);
                    }
                    excluded_sc_windows.extend(windows);
                }

                display
                    .raw_handle()
                    .as_content_filter_excluding_windows(
                        self.shareable_content.clone(),
                        excluded_sc_windows,
                    )
                    .ok_or(SourceError::AsContentFilter)?
            }
        };

        debug!("SCK content filter: {:?}", content_filter);

        let settings = stream_settings(
            &self.config,
            &self.video_info,
            self.system_audio,
            captures_window,
            self.config.crop_bounds,
        );
        cap_fail::fail_err!(
            "macos::ScreenCaptureActor::new",
            ns::Error::with_domain(ns::ErrorDomain::os_status(), 69420, None)
        );

        let video_frame_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));

        let expected_width = self.video_info.width as usize;
        let expected_height = self.video_info.height as usize;
        let frame_scaler: Arc<Mutex<Option<FrameScaler>>> = Arc::new(Mutex::new(None));
        let scaling_logged = Arc::new(AtomicBool::new(false));
        let scaled_frame_count = Arc::new(AtomicU64::new(0));

        let (stall_health_tx, stall_health_rx) =
            tokio::sync::mpsc::channel::<output_pipeline::PipelineHealthEvent>(32);
        let frame_accounting = Arc::new(ScreenFrameAccounting::with_capture_buffers(
            settings.queue_depth().max(0) as u64,
        ));

        let rebuild_params = Arc::new(CapturerRebuildParams {
            display_id: self.config.display.clone(),
            config: self.config.clone(),
            system_audio: self.system_audio,
            leave_out_hidden_sinks: self.leave_out_hidden_sinks,
            excluded_windows: self.excluded_windows.clone(),
            hide_desktop_icons: self.hide_desktop_icons,
            video_info: self.video_info,
            video_tx: video_tx.clone(),
            audio_tx: audio_tx.clone(),
            error_tx: error_tx.clone(),
            video_frame_counter: video_frame_counter.clone(),
            drop_counter: drop_counter.clone(),
            system_audio_frame_counter: system_audio_frame_counter.clone(),
            system_audio_drop_counter: system_audio_drop_counter.clone(),
            frame_scaler: frame_scaler.clone(),
            scaling_logged: scaling_logged.clone(),
            scaled_frame_count: scaled_frame_count.clone(),
            stall_health_tx: stall_health_tx.clone(),
            frame_accounting: frame_accounting.clone(),
            region_window: region_window.clone(),
        });

        let released = Arc::new(AtomicBool::new(false));
        let builder = scap_screencapturekit::Capturer::builder(content_filter, settings)
            .with_screen_status_samples()
            .with_output_sample_buf_cb({
                let released = released.clone();
                let video_frame_count = video_frame_counter.clone();
                let drop_counter = drop_counter.clone();
                let sys_audio_drop_counter = system_audio_drop_counter.clone();
                let sys_audio_frame_counter = system_audio_frame_counter.clone();
                let stall_health_tx = stall_health_tx.clone();
                let mut loss =
                    CaptureLossTracker::new(self.config.fps, display, frame_accounting.clone());
                move |frame| {
                    if released.load(atomic::Ordering::Relaxed) {
                        return;
                    }
                    let sample_buffer = frame.sample_buf();

                    let mach_timestamp =
                        cm::Clock::convert_host_time_to_sys_units(sample_buffer.pts());
                    let timestamp = Timestamp::MachAbsoluteTime(
                        cap_timestamp::MachAbsoluteTimestamp::new(mach_timestamp),
                    );

                    match &frame {
                        scap_screencapturekit::Frame::ScreenStatus(frame) => {
                            loss.status(frame);
                        }
                        scap_screencapturekit::Frame::Screen(frame) => {
                            let receipt = loss.frame(frame, mach_timestamp);
                            let carry = receipt.loss;
                            let Some(image_buf) = frame.image_buf() else {
                                loss.dropped(carry);
                                return;
                            };
                            if image_buf.height() == 0 || image_buf.width() == 0 {
                                loss.dropped(carry);
                                return;
                            }

                            let frame_width = image_buf.width();
                            let frame_height = image_buf.height();

                            let final_sample_buf =
                                if frame_width != expected_width || frame_height != expected_height
                                {
                                    let Ok(mut scaler_guard) = frame_scaler.lock() else {
                                        drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                        loss.dropped(carry);
                                        return;
                                    };

                                    if scaler_guard.is_none() {
                                        *scaler_guard =
                                            FrameScaler::new(expected_width, expected_height);

                                        if scaler_guard.is_some() {
                                            info!(
                                                expected_width,
                                                expected_height,
                                                frame_width,
                                                frame_height,
                                                "Display configuration changed, scaling frames to match original dimensions"
                                            );
                                        } else {
                                            warn!(
                                                "Failed to create frame scaler, dropping mismatched frames"
                                            );
                                        }
                                        scaling_logged.store(true, atomic::Ordering::Relaxed);
                                    }

                                    let Some(scaler) = scaler_guard.as_ref() else {
                                        drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                        loss.dropped(carry);
                                        return;
                                    };

                                    let Some(scaled) = scaler.scale_frame(sample_buffer) else {
                                        drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                        loss.dropped(carry);
                                        return;
                                    };

                                    let count =
                                        scaled_frame_count.fetch_add(1, atomic::Ordering::Relaxed)
                                            + 1;
                                    if count.is_multiple_of(300) {
                                        debug!(scaled_frames = count, "Scaling frames");
                                    }

                                    scaled
                                } else {
                                    if scaling_logged.swap(false, atomic::Ordering::Relaxed) {
                                        let count =
                                            scaled_frame_count.swap(0, atomic::Ordering::Relaxed);
                                        info!(
                                            scaled_frames = count,
                                            "Display dimensions restored, resuming direct capture"
                                        );
                                        if let Ok(mut guard) = frame_scaler.lock() {
                                            *guard = None;
                                        }
                                    }

                                    sample_buffer.retained()
                                };

                            let final_sample_buf = match &region_window {
                                Some(region) => {
                                    let Some(frame) = region.frame(final_sample_buf) else {
                                        drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                        loss.dropped(carry);
                                        return;
                                    };
                                    frame
                                }
                                None => final_sample_buf,
                            };

                            cap_fail::fail_ret!("screen_capture video frame skip");

                            video_frame_count.fetch_add(1, atomic::Ordering::Relaxed);

                            match output_pipeline::send_with_stall_budget_flume(
                                &video_tx,
                                VideoFrame {
                                    sample_buf: final_sample_buf,
                                    timestamp: region_window
                                        .as_ref()
                                        .map_or(timestamp, |region| region.stamped(mach_timestamp)),
                                    capture: Some(receipt),
                                },
                                "screen-video",
                                &stall_health_tx,
                            ) {
                                output_pipeline::StallSendOutcome::Sent => {}
                                output_pipeline::StallSendOutcome::StalledAndDropped { .. } => {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                    loss.dropped(carry);
                                }
                                output_pipeline::StallSendOutcome::Disconnected => {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                }
                            }
                        }
                        scap_screencapturekit::Frame::Audio(_) => {
                            use ffmpeg::ChannelLayout;

                            cap_fail::fail_ret!("screen_capture audio frame skip");

                            let Some(audio_tx) = &mut audio_tx else {
                                return;
                            };

                            let Ok(buf_list) = sample_buffer.audio_buf_list::<2>() else {
                                warn!("Failed to extract audio buffer list from sample, dropping audio chunk");
                                return;
                            };
                            let Ok(slice) = buf_list.block().as_slice() else {
                                warn!("Failed to get audio buffer slice, dropping audio chunk");
                                return;
                            };

                            let mut frame = ffmpeg::frame::Audio::new(
                                ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
                                sample_buffer.num_samples() as usize,
                                ChannelLayout::STEREO,
                            );
                            frame.set_rate(48_000);
                            let data_bytes_size =
                                buf_list.list().buffers[0].data_bytes_size as usize;
                            for i in 0..frame.planes() {
                                let start = i.saturating_mul(data_bytes_size);
                                let end = start.saturating_add(data_bytes_size);
                                let Some(source) = slice.get(start..end) else {
                                    warn!("Audio buffer slice too small for plane data, dropping audio chunk");
                                    return;
                                };
                                let destination = frame.data_mut(i);
                                if destination.len() != source.len() {
                                    warn!("Audio frame plane size mismatch, dropping audio chunk");
                                    return;
                                }
                                destination.copy_from_slice(source);
                            }

                            match output_pipeline::send_with_stall_budget_futures(
                                audio_tx,
                                AudioFrame::new(frame, timestamp),
                                "screen-system-audio",
                                &stall_health_tx,
                            ) {
                                output_pipeline::StallSendOutcome::Sent => {
                                    sys_audio_frame_counter
                                        .fetch_add(1, atomic::Ordering::Relaxed);
                                }
                                output_pipeline::StallSendOutcome::StalledAndDropped { .. }
                                | output_pipeline::StallSendOutcome::Disconnected => {
                                    sys_audio_drop_counter
                                        .fetch_add(1, atomic::Ordering::Relaxed);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            })
            .with_stop_with_err_cb({
                let video_frame_count = video_frame_counter.clone();
                let error_tx = error_tx.clone();
                move |_, err| {
                    debug!(
                        "Capturer stopping after creating {} video frames",
                        video_frame_count.load(atomic::Ordering::Relaxed)
                    );

                    let _ = error_tx.send(err.retained());
                }
            });

        let cancel_token = CancellationToken::new();
        let capturer = Capturer::new(builder.build()?, self.config.crop_bounds, released);

        Ok((
            VideoSourceConfig {
                inner: ChannelVideoSourceConfig::new(self.video_info, video_rx),
                capturer: capturer.clone(),
                error_rx: error_rx.resubscribe(),
                video_frame_counter: video_frame_counter.clone(),
                drop_counter,
                cancel_token: cancel_token.clone(),
                drop_guard: cancel_token.drop_guard(),
                rebuild_params: rebuild_params.clone(),
                stall_health_rx: Some(stall_health_rx),
                frame_accounting,
                hidden_sink,
            },
            audio_rx.map(|rx| {
                SystemAudioSourceConfig(
                    ChannelAudioSourceConfig::new(self.audio_info(), rx),
                    capturer,
                    error_rx,
                    system_audio_frame_counter,
                    system_audio_drop_counter,
                    rebuild_params,
                    false,
                )
            }),
        ))
    }
}

// Public

pub struct StartCapturing;

// External

pub struct NewFrame(pub scap_screencapturekit::Frame);

// Internal

pub struct CaptureError(pub arc::R<ns::Error>);

type StreamReply = BoxFuture<'static, Result<(), arc::R<ns::Error>>>;

/// The native calls a recording makes on its stream. Each returns a future
/// that holds no reference to the stream.
trait CaptureStream: Send + 'static {
    fn request_start(&self) -> StreamReply;
    fn request_stop(&self) -> StreamReply;
    fn update_cfg(&self, config: &sc::StreamCfg) -> StreamReply;
    fn update_content_filter(&self, filter: &sc::ContentFilter) -> StreamReply;
}

impl CaptureStream for scap_screencapturekit::Capturer {
    fn request_start(&self) -> StreamReply {
        scap_screencapturekit::Capturer::request_start(self).boxed()
    }

    fn request_stop(&self) -> StreamReply {
        #[cfg(test)]
        if stop_stall::armed() {
            return futures::future::pending().boxed();
        }
        scap_screencapturekit::Capturer::request_stop(self).boxed()
    }

    fn update_cfg(&self, config: &sc::StreamCfg) -> StreamReply {
        scap_screencapturekit::Capturer::update_cfg(self, config).boxed()
    }

    fn update_content_filter(&self, filter: &sc::ContentFilter) -> StreamReply {
        scap_screencapturekit::Capturer::update_content_filter(self, filter).boxed()
    }
}

/// The one place a recording's native stream lives. Every clone of
/// [`Capturer`] reaches the stream through it and none keeps the stream
/// itself, so taking the stream out releases it whatever else is still alive.
struct StreamSlot {
    stream: Mutex<Option<Box<dyn CaptureStream>>>,
    /// Set when the stream is taken out; its sample callback then drops what
    /// it is still handed.
    released: Arc<AtomicBool>,
}

impl StreamSlot {
    fn call<R>(&self, call: impl FnOnce(&dyn CaptureStream) -> R) -> Option<R> {
        let stream = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(call(stream.as_deref()?))
    }

    fn take(&self) -> Option<Box<dyn CaptureStream>> {
        self.released.store(true, atomic::Ordering::Relaxed);
        self.stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Frees `stream` on a thread of its own and reports whether that finished
/// within `limit`. Freeing a stream can wait on the system, so it runs
/// neither on the caller nor on the runtime's blocking pool, where a free
/// that never returns would hold up shutdown.
async fn release_stream(stream: Box<dyn CaptureStream>, limit: Duration) -> bool {
    let (released_tx, released_rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name(STREAM_RELEASE_THREAD.to_string())
        .spawn(move || {
            drop(stream);
            #[cfg(test)]
            stop_stall::count_release();
            released_tx.send(()).ok();
        });
    // A thread that could not be started has dropped the stream right here.
    if spawned.is_err() {
        return true;
    }
    matches!(tokio::time::timeout(limit, released_rx).await, Ok(Ok(())))
}

struct Capturer {
    started: Arc<AtomicBool>,
    stream: Arc<StreamSlot>,
    /// The size of the source rect this stream reads now. A restart builds
    /// a new stream for the window's size at that moment, so this is kept
    /// per stream rather than per recording.
    source_size: Arc<Mutex<Option<LogicalSize>>>,
}

impl Clone for Capturer {
    fn clone(&self) -> Self {
        Self {
            started: self.started.clone(),
            stream: self.stream.clone(),
            source_size: self.source_size.clone(),
            // error_rx: self.error_rx.resubscribe(),
        }
    }
}

impl Capturer {
    fn new(
        stream: impl CaptureStream,
        crop_bounds: Option<super::CropBounds>,
        released: Arc<AtomicBool>,
    ) -> Self {
        Self {
            started: Arc::new(AtomicBool::new(false)),
            stream: Arc::new(StreamSlot {
                stream: Mutex::new(Some(Box::new(stream))),
                released,
            }),
            source_size: Arc::new(Mutex::new(crop_bounds.map(|bounds| bounds.size()))),
        }
    }

    fn source_size(&self) -> Option<LogicalSize> {
        self.source_size.lock().ok().and_then(|size| *size)
    }

    fn mark_stopped(&self) {
        self.started.store(false, atomic::Ordering::Relaxed);
    }

    async fn start(&self) -> anyhow::Result<()> {
        if self
            .started
            .compare_exchange(
                false,
                true,
                atomic::Ordering::Relaxed,
                atomic::Ordering::Relaxed,
            )
            .is_ok()
        {
            self.stream
                .call(|stream| stream.request_start())
                .ok_or_else(|| anyhow!("Screen capture stream was released"))?
                .await
                .map_err(|err| anyhow!(format!("{err}")))?;
        }

        Ok(())
    }

    fn update_cfg(&self, config: &sc::StreamCfg) -> Option<StreamReply> {
        self.stream.call(|stream| stream.update_cfg(config))
    }

    fn update_content_filter(&self, filter: &sc::ContentFilter) -> Option<StreamReply> {
        self.stream
            .call(|stream| stream.update_content_filter(filter))
    }

    async fn stop(&self) -> anyhow::Result<()> {
        self.stop_within(STREAM_STOP_ACK_LIMIT, STREAM_RELEASE_LIMIT)
            .await
    }

    async fn stop_within(
        &self,
        acknowledge_within: Duration,
        release_within: Duration,
    ) -> anyhow::Result<()> {
        if self
            .started
            .compare_exchange(
                true,
                false,
                atomic::Ordering::Relaxed,
                atomic::Ordering::Relaxed,
            )
            .is_ok()
            && let Some(acknowledged) = self.stream.call(|stream| stream.request_stop())
        {
            let asked = Instant::now();
            let acknowledged = tokio::time::timeout(acknowledge_within, acknowledged).await;
            match acknowledged {
                Ok(result) => result.context("capturer_stop")?,
                Err(_) => {
                    self.release_unacknowledged(asked.elapsed(), release_within)
                        .await?
                }
            }
        }

        Ok(())
    }

    /// ScreenCaptureKit did not acknowledge the stop. The stream is released
    /// so that nothing of it is held when the stop is reported; an
    /// acknowledgement that still arrives finds nobody waiting.
    async fn release_unacknowledged(
        &self,
        waited: Duration,
        release_within: Duration,
    ) -> anyhow::Result<()> {
        let released = match self.stream.take() {
            Some(stream) => release_stream(stream, release_within).await,
            None => true,
        };
        let waited_ms = waited.as_millis() as u64;
        if released {
            warn!(
                waited_ms,
                "ScreenCaptureKit did not acknowledge the stream stop; released the stream"
            );
            Ok(())
        } else {
            warn!(
                waited_ms,
                "ScreenCaptureKit did not acknowledge the stream stop and releasing the stream did not finish"
            );
            Err(anyhow!(
                "Screen capture stream stop was not acknowledged and its release did not finish"
            ))
        }
    }
}

#[cfg(test)]
pub(crate) mod stop_stall {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static ARMED: AtomicBool = AtomicBool::new(false);
    static RELEASES: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn armed() -> bool {
        ARMED.load(Ordering::Acquire)
    }

    pub(super) fn count_release() {
        if armed() {
            RELEASES.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub(crate) fn releases() -> usize {
        RELEASES.load(Ordering::Acquire)
    }

    /// While held, a real stream's stop request is never sent, so it is never
    /// acknowledged and the stream keeps delivering.
    pub(crate) struct Armed(());

    pub(crate) fn arm() -> Armed {
        ARMED.store(true, Ordering::Release);
        Armed(())
    }

    impl Drop for Armed {
        fn drop(&mut self) {
            ARMED.store(false, Ordering::Release);
        }
    }

    /// Held by each test that arms the stall, so one test's stall never
    /// reaches another test's stream.
    pub(crate) static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub(crate) const ACK_LIMIT: std::time::Duration = super::STREAM_STOP_ACK_LIMIT;
    pub(crate) const UNACKNOWLEDGED: &str = "did not acknowledge the stream stop";

    /// What the tasks of a current-thread test log while the guard lives.
    #[derive(Clone, Default)]
    pub(crate) struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for CapturedLog {
        type Writer = Self;

        fn make_writer(&self) -> Self::Writer {
            self.clone()
        }
    }

    impl CapturedLog {
        pub(crate) fn start() -> (Self, tracing::subscriber::DefaultGuard) {
            let log = Self::default();
            let subscriber = tracing_subscriber::fmt().with_writer(log.clone()).finish();
            (log, tracing::subscriber::set_default(subscriber))
        }

        pub(crate) fn count(&self, needle: &str) -> usize {
            String::from_utf8_lossy(&self.0.lock().unwrap())
                .matches(needle)
                .count()
        }

        pub(crate) fn lines(&self, needle: &str) -> Vec<String> {
            String::from_utf8_lossy(&self.0.lock().unwrap())
                .lines()
                .filter(|line| line.contains(needle))
                .map(str::to_owned)
                .collect()
        }
    }

    /// The length of a track: a media file, or a directory of fragments
    /// beside their `init.mp4`.
    pub(crate) fn track_duration(path: &std::path::Path) -> std::time::Duration {
        use cap_enc_ffmpeg::remux::{
            concatenate_m4s_segments_with_init, get_media_duration, probe_media_valid,
        };

        if !path.is_dir() {
            assert!(
                probe_media_valid(path),
                "{} is not readable",
                path.display()
            );
            return get_media_duration(path).unwrap();
        }
        let mut fragments: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "m4s"))
            .collect();
        fragments.sort();
        let joined = path.join("joined.mp4");
        concatenate_m4s_segments_with_init(&path.join("init.mp4"), &fragments, &joined).unwrap();
        get_media_duration(&joined).unwrap()
    }

    pub(crate) fn packets_to_the_end(path: &std::path::Path) -> usize {
        ffmpeg::format::input(path).unwrap().packets().count()
    }
}

pub struct VideoSourceConfig {
    inner: ChannelVideoSourceConfig<VideoFrame>,
    capturer: Capturer,
    error_rx: broadcast::Receiver<arc::R<ns::Error>>,
    cancel_token: CancellationToken,
    drop_guard: DropGuard,
    video_frame_counter: Arc<AtomicU32>,
    drop_counter: Arc<AtomicU64>,
    rebuild_params: Arc<CapturerRebuildParams>,
    stall_health_rx: Option<tokio::sync::mpsc::Receiver<output_pipeline::PipelineHealthEvent>>,
    frame_accounting: Arc<ScreenFrameAccounting>,
    hidden_sink: HiddenSinkExclusion,
}

impl VideoSourceConfig {
    pub fn frame_accounting(&self) -> Arc<ScreenFrameAccounting> {
        self.frame_accounting.clone()
    }
}

pub struct VideoSource {
    inner: ChannelVideoSource<VideoFrame>,
    capturer: Capturer,
    cancel_token: CancellationToken,
    video_frame_counter: Arc<AtomicU32>,
    drop_counter: Arc<AtomicU64>,
    _drop_guard: DropGuard,
    health_tx: output_pipeline::HealthSender,
    active_capturer: Arc<Mutex<Option<Capturer>>>,
}

impl output_pipeline::VideoSource for VideoSource {
    type Config = VideoSourceConfig;
    type Frame = VideoFrame;

    async fn setup(
        config: Self::Config,
        video_tx: mpsc::Sender<Self::Frame>,
        ctx: &mut SetupCtx,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let VideoSourceConfig {
            inner,
            capturer,
            mut error_rx,
            cancel_token,
            drop_guard,
            video_frame_counter,
            drop_counter,
            rebuild_params,
            stall_health_rx,
            frame_accounting: _,
            hidden_sink,
        } = config;

        let monitor_cancel = cancel_token.clone();
        let pipeline_cancel = ctx.stop_token();
        let stop_signal = ctx.stop_signal();
        let paused = ctx.paused();
        let health_tx = ctx.health_tx().clone();

        if let Some(mut stall_rx) = stall_health_rx {
            let forward_tx = ctx.health_tx().clone();
            let forward_cancel = cancel_token.clone();
            ctx.tasks()
                .spawn("screen-capture-stall-forwarder", async move {
                    loop {
                        tokio::select! {
                            _ = forward_cancel.cancelled() => break Ok(()),
                            event = stall_rx.recv() => match event {
                                Some(ev) => output_pipeline::emit_health(&forward_tx, ev),
                                None => break Ok(()),
                            }
                        }
                    }
                });
        }
        let active_capturer: Arc<Mutex<Option<Capturer>>> = Arc::new(Mutex::new(None));
        let active_capturer_for_stop = active_capturer.clone();
        let original_capturer = capturer.clone();

        if let Some(window) = capturable_window(
            &rebuild_params.config,
            &rebuild_params.excluded_windows,
            "follow",
        )
        .cloned()
        {
            let follow_cancel = cancel_token.clone();
            let params = rebuild_params.clone();
            let active_capturer = active_capturer.clone();
            let original_capturer = capturer.clone();
            ctx.tasks()
                .spawn("screen-capture-window-follow", async move {
                    let mut display_scale: Option<f64> = None;
                    let mut last_change: Option<Instant> = None;
                    loop {
                        let interval = if last_change
                            .is_some_and(|at| at.elapsed() < WINDOW_FOLLOW_ACTIVE_FOR)
                        {
                            WINDOW_FOLLOW_INTERVAL
                        } else {
                            WINDOW_FOLLOW_IDLE_INTERVAL
                        };
                        select! {
                            _ = follow_cancel.cancelled() => break Ok(()),
                            _ = tokio::time::sleep(interval) => {}
                        }
                        let capturer = active_capturer
                            .lock()
                            .ok()
                            .and_then(|active| active.clone())
                            .unwrap_or_else(|| original_capturer.clone());
                        // A stopped stream, paused or waiting on a restart, takes
                        // the window's size when it is rebuilt.
                        if !capturer.started.load(atomic::Ordering::Relaxed) {
                            continue;
                        }
                        if display_scale.is_none() {
                            display_scale = Display::from_id(&params.display_id)
                                .map(|display| display.raw_handle().scale().unwrap_or(1.0));
                        }
                        let Some(scale) = display_scale else {
                            continue;
                        };
                        let Some(crop) = current_window_crop(&window, scale) else {
                            continue;
                        };
                        if capturer.source_size() == Some(crop.size()) {
                            continue;
                        }
                        last_change = Some(Instant::now());
                        let Some(update) = capturer.update_cfg(&stream_settings(
                            &params.config,
                            &params.video_info,
                            params.system_audio,
                            true,
                            Some(crop),
                        )) else {
                            continue;
                        };
                        match update.await {
                            Ok(()) => {
                                debug!(?crop, "Window capture follows the window's new size");
                                if let Ok(mut size) = capturer.source_size.lock() {
                                    *size = Some(crop.size());
                                }
                            }
                            Err(error) => warn!(%error, "Could not resize the window capture"),
                        }
                    }
                });
        }

        ctx.tasks().spawn("screen-capture-monitor", async move {
            let mut restart_count = 0u32;
            let mut window_watch =
                window_to_watch(&rebuild_params.config, &rebuild_params.excluded_windows)
                    .map(|window| (window, tokio::time::interval(WINDOW_WATCH_INTERVAL), 0u32));
            let mut region_watch = rebuild_params.region_window.clone().map(|region| {
                (
                    WindowWatch::new(region.gate.clone()),
                    region.window,
                    0u8,
                    region,
                )
            });
            let mut hidden_sink_watch = hidden_sink.watch();

            loop {
                select! {
                    _ = monitor_cancel.cancelled() => break Ok(()),
                    _ = async {
                        match hidden_sink_watch.as_mut() {
                            Some(watch) => watch.interval.tick().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let Some(watch) = hidden_sink_watch.as_mut() else {
                            continue;
                        };
                        if !hidden_sink::any_shown_or_closed(&watch.exclusion.windows) {
                            watch.retry.reset();
                            continue;
                        }
                        let capturer = active_capturer
                            .lock()
                            .ok()
                            .and_then(|guard| guard.clone())
                            .unwrap_or_else(|| original_capturer.clone());
                        let released = match move_hidden_sink_exclusion(
                            &rebuild_params,
                            &capturer,
                            watch,
                        )
                        .await
                        {
                            HiddenSinkMove::Moved => {
                                info!(
                                    excluded = watch.exclusion.windows.len(),
                                    "Moved the hidden audio sink exclusion off a window that is now shown"
                                );
                                watch.retry.reset();
                                false
                            }
                            HiddenSinkMove::Released => {
                                info!(
                                    "Hidden audio sink exclusion released; no window is left out of the video"
                                );
                                true
                            }
                            HiddenSinkMove::Waiting | HiddenSinkMove::NeedsFallback => false,
                            HiddenSinkMove::Failed(error) => {
                                if watch.retry.failed() {
                                    warn!(%error, "Could not move the hidden audio sink exclusion; retrying");
                                }
                                false
                            }
                        };
                        if released {
                            hidden_sink_watch = None;
                        }
                    }
                    _ = async {
                        match window_watch.as_mut() {
                            Some((_, interval, _)) => interval.tick().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let Some((window, _, missed)) = window_watch.as_mut() else {
                            continue;
                        };
                        if recorded_window_exists(window) {
                            *missed = 0;
                            continue;
                        }
                        *missed += 1;
                        if *missed < WINDOW_GONE_CHECKS {
                            continue;
                        }
                        // A window filter keeps its stream running after the window closes or
                        // its app quits; ScreenCaptureKit just stops sending frames. The stream
                        // is alive, so it is stopped normally with the pipeline.
                        warn!(
                            %window,
                            "Screen capture source disappeared (recorded window closed); keeping what was recorded"
                        );
                        if window_is_gone(window) {
                            window_presence::note_window_closed_end();
                        }
                        output_pipeline::emit_health(
                            &health_tx,
                            output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                target: "window".to_string(),
                            },
                        );
                        stop_signal.mark_user_stopped();
                        pipeline_cancel.cancel();
                        break Ok(());
                    }
                    _ = async {
                        match region_watch.as_mut() {
                            Some((watch, ..)) => watch.wake().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let Some((watch, window, black_owed, region)) = region_watch.as_mut()
                        else {
                            continue;
                        };
                        // The wait for a closed window runs only while this
                        // stream is recording: not before its start or in a pause.
                        let recording = !paused.load(atomic::Ordering::Relaxed)
                            && active_capturer
                                .lock()
                                .ok()
                                .and_then(|active| active.clone())
                                .unwrap_or_else(|| original_capturer.clone())
                                .started
                                .load(atomic::Ordering::Relaxed);
                        let now = cm::Clock::make_host_time_from_sys_units(cidre::mach::abs_time())
                            .as_secs();
                        let away = region.gate.away();
                        if away {
                            region.checking_at(now);
                        }
                        let sighting = window.sighting(away);
                        let watched = watch.sighted(sighting, recording);
                        // A fading window is still shown, so the last frame
                        // of it can be what is left on a still screen.
                        if sighting.is_some_and(|sighting| sighting != WindowSighting::Fading)
                            && region.gate.away()
                        {
                            region.away_at(now);
                        }
                        // Owed at the turn and at the check after it: a frame
                        // captured before the turn can still arrive after the first.
                        if let Some(picture) = watched.turned {
                            *black_owed = if picture == Picture::Black { 2 } else { 0 };
                        }
                        if recording {
                            if *black_owed > 0 && region.record_black(&rebuild_params.video_tx) {
                                *black_owed -= 1;
                            }
                            region.show_held(now, &rebuild_params.video_tx);
                        }
                        if !watched.stop {
                            continue;
                        }
                        warn!(
                            "Screen capture source disappeared (recorded window stayed closed); keeping what was recorded"
                        );
                        window_presence::note_window_closed_end();
                        output_pipeline::emit_health(
                            &health_tx,
                            output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                target: "window".to_string(),
                            },
                        );
                        stop_signal.mark_user_stopped();
                        pipeline_cancel.cancel();
                        break Ok(());
                    }
                    recv = error_rx.recv() => {
                        let err = match recv {
                            Ok(err) => err,
                            Err(broadcast::error::RecvError::Closed) => break Ok(()),
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                warn!("Screen capture error channel lagged; continuing");
                                continue;
                            }
                        };

                        let user_stopped = is_user_stop_error(err.as_ref());
                        if user_stopped || is_capture_source_gone_error(err.as_ref()) {
                            if let Ok(guard) = active_capturer.lock() {
                                match guard.as_ref() {
                                    Some(c) => c.mark_stopped(),
                                    None => original_capturer.mark_stopped(),
                                }
                            } else {
                                original_capturer.mark_stopped();
                            }

                            if user_stopped {
                                info!(
                                    "Screen capture stream stopped from macOS sharing controls"
                                );
                            } else {
                                // The stream is already dead, so failing here would leave Stop
                                // and Quit waiting on a capture that can never confirm cleanup.
                                warn!(
                                    captures_window = rebuild_params.config.window.is_some(),
                                    "Screen capture source disappeared (window closed or display unavailable); keeping what was recorded"
                                );
                                // A quit app ends its window's stream with this
                                // error before the watcher has missed it twice.
                                if rebuild_params.config.window.as_ref().is_some_and(window_is_gone) {
                                    window_presence::note_window_closed_end();
                                }
                                output_pipeline::emit_health(
                                    &health_tx,
                                    output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                        target: if rebuild_params.config.window.is_some() {
                                            "window"
                                        } else {
                                            "display"
                                        }
                                        .to_string(),
                                    },
                                );
                            }
                            stop_signal.mark_user_stopped();
                            pipeline_cancel.cancel();
                            break Ok(());
                        }

                        if is_system_stop_error(err.as_ref()) {
                            if monitor_cancel.is_cancelled() {
                                break Ok(());
                            }

                            if let Ok(guard) = active_capturer.lock() {
                                match guard.as_ref() {
                                    Some(c) => c.mark_stopped(),
                                    None => original_capturer.mark_stopped(),
                                }
                            } else {
                                original_capturer.mark_stopped();
                            }

                            if restart_count >= MAX_CAPTURE_RESTARTS {
                                error!(
                                    restart_count,
                                    max_restarts = MAX_CAPTURE_RESTARTS,
                                    "Screen capture failed after max restart attempts"
                                );
                                return Err(anyhow!(system_stop_message()));
                            }

                            restart_count += 1;
                            warn!(
                                restart_count,
                                max_restarts = MAX_CAPTURE_RESTARTS,
                                "Screen capture stream stopped by system, attempting restart"
                            );

                            output_pipeline::emit_health(
                                &health_tx,
                                output_pipeline::PipelineHealthEvent::SourceRestarting,
                            );

                            tokio::time::sleep(RESTART_DELAY).await;

                            if monitor_cancel.is_cancelled() {
                                break Ok(());
                            }

                            if Display::from_id(&rebuild_params.display_id).is_none() {
                                error!(
                                    display_id = ?rebuild_params.display_id,
                                    "Capture target display is gone; aborting restart"
                                );
                                output_pipeline::emit_health(
                                    &health_tx,
                                    output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                        target: "display".to_string(),
                                    },
                                );
                                return Err(anyhow!(
                                    "Capture target display disappeared: {:?}",
                                    rebuild_params.display_id
                                ));
                            }

                            let writers = hidden_sink_watch
                                .take()
                                .map(|watch| watch.exclusion.writers)
                                .unwrap_or_default();
                            match rebuild_capturer(&rebuild_params, writers).await {
                                Ok((new_capturer, exclusion)) => {
                                    if let Ok(mut guard) = active_capturer.lock() {
                                        *guard = Some(new_capturer);
                                    }
                                    hidden_sink_watch = exclusion.watch();
                                    info!(
                                        restart_count,
                                        "macOS screen capture restarted successfully"
                                    );
                                    output_pipeline::emit_health(
                                        &health_tx,
                                        output_pipeline::PipelineHealthEvent::SourceRestarted,
                                    );
                                    continue;
                                }
                                Err(e) => {
                                    error!(
                                        restart_count,
                                        error = %e,
                                        "Failed to restart macOS screen capture"
                                    );
                                    return Err(anyhow!(
                                        "Screen capture restart failed after {} attempts: {e}",
                                        restart_count
                                    ));
                                }
                            }
                        }

                        // didStopWithError means the stream has already stopped, so Stop must
                        // not wait on it, or it can never confirm cleanup.
                        if let Ok(guard) = active_capturer.lock() {
                            match guard.as_ref() {
                                Some(c) => c.mark_stopped(),
                                None => original_capturer.mark_stopped(),
                            }
                        } else {
                            original_capturer.mark_stopped();
                        }
                        error!(error = %err, "Screen capture stream stopped with an error");
                        return Err(anyhow!(format!("{err}")));
                    }
                }
            }
        });

        let stats_health_tx = ctx.health_tx().clone();
        ChannelVideoSource::setup(inner, video_tx, ctx)
            .await
            .map(|source| Self {
                inner: source,
                capturer,
                cancel_token,
                _drop_guard: drop_guard,
                video_frame_counter,
                drop_counter,
                health_tx: stats_health_tx,
                active_capturer: active_capturer_for_stop,
            })
    }

    fn start(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
        async move {
            self.capturer.start().await?;

            tokio::spawn({
                let video_frame_count = self.video_frame_counter.clone();
                let drop_counter = self.drop_counter.clone();
                let health_tx = self.health_tx.clone();
                async move {
                    let mut prev_frames = 0u32;
                    let mut prev_drops = 0u64;
                    loop {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        let current_frames = video_frame_count.load(atomic::Ordering::Relaxed);
                        let current_drops = drop_counter.load(atomic::Ordering::Relaxed);

                        let frame_delta = current_frames.saturating_sub(prev_frames);
                        let drop_delta = current_drops.saturating_sub(prev_drops);

                        if frame_delta > 0 {
                            let drop_rate = 100.0 * drop_delta as f64
                                / (frame_delta as f64 + drop_delta as f64);
                            if drop_rate > 5.0 {
                                warn!(
                                    frames = frame_delta,
                                    drops = drop_delta,
                                    drop_rate_pct = format!("{:.1}%", drop_rate),
                                    total_frames = current_frames,
                                    total_drops = current_drops,
                                    "Screen capture frame drop rate exceeds 5% threshold"
                                );
                                output_pipeline::emit_health(
                                    &health_tx,
                                    output_pipeline::PipelineHealthEvent::FrameDropRateHigh {
                                        source: "screen-video".to_string(),
                                        rate_pct: drop_rate,
                                    },
                                );
                            } else {
                                debug!(
                                    frames = frame_delta,
                                    drops = drop_delta,
                                    drop_rate_pct = format!("{:.1}%", drop_rate),
                                    total_frames = current_frames,
                                    "Screen capture stats"
                                );
                            }
                        }

                        prev_frames = current_frames;
                        prev_drops = current_drops;
                    }
                }
                .with_cancellation_token_owned(self.cancel_token.clone())
                .in_current_span()
            });

            Ok(())
        }
        .boxed()
    }

    fn stop(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
        async move {
            debug!(
                "Capturer stopping after creating {} video frames",
                self.video_frame_counter.load(atomic::Ordering::Relaxed)
            );

            self.cancel_token.cancel();

            let capturer_to_stop = self
                .active_capturer
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());

            let target = capturer_to_stop.as_ref().unwrap_or(&self.capturer);

            let stop_result =
                tokio::time::timeout(std::time::Duration::from_secs(5), target.stop()).await;

            match stop_result {
                Ok(result) => result,
                Err(_) => {
                    error!("Screen capturer stop timed out after 5s");
                    Err(anyhow::anyhow!(
                        "Screen capturer stop timed out after 5s — native resources may not be fully released"
                    ))
                }
            }
        }
        .boxed()
    }

    fn video_info(&self) -> VideoInfo {
        self.inner.video_info()
    }
}

fn is_system_stop_error(err: &ns::Error) -> bool {
    err.code() == sc::error::code::SYSTEM_STOPPED_STREAM as ns::Integer
        && err.domain().to_string() == sc::error::domain().to_string()
}

fn is_user_stop_error(err: &ns::Error) -> bool {
    err.code() == sc::error::code::USER_STOPPED as ns::Integer
        && err.domain().to_string() == sc::error::domain().to_string()
}

/// `SCStreamErrorNoCaptureSource`: the recorded window closed, or the display went away or
/// slept. Nothing can be captured, but everything recorded so far is intact.
fn is_capture_source_gone_error(err: &ns::Error) -> bool {
    is_capture_source_gone(err.domain().to_string(), err.code())
}

fn is_capture_source_gone(domain: String, code: ns::Integer) -> bool {
    code == sc::error::code::NO_CAPTURE_SOURCE as ns::Integer
        && domain == sc::error::domain().to_string()
}

fn system_stop_message() -> &'static str {
    "Screen capture stopped because macOS made the display unavailable. This commonly happens when the lid is closed or the display sleeps."
}

struct CapturerRebuildParams {
    display_id: DisplayId,
    config: Config,
    system_audio: bool,
    leave_out_hidden_sinks: bool,
    excluded_windows: Vec<WindowId>,
    hide_desktop_icons: bool,
    video_info: VideoInfo,
    video_tx: flume::Sender<VideoFrame>,
    audio_tx: Option<mpsc::Sender<AudioFrame>>,
    error_tx: broadcast::Sender<arc::R<ns::Error>>,
    video_frame_counter: Arc<AtomicU32>,
    drop_counter: Arc<AtomicU64>,
    system_audio_frame_counter: Arc<AtomicU64>,
    system_audio_drop_counter: Arc<AtomicU64>,
    frame_scaler: Arc<Mutex<Option<FrameScaler>>>,
    scaling_logged: Arc<AtomicBool>,
    scaled_frame_count: Arc<AtomicU64>,
    stall_health_tx: output_pipeline::HealthSender,
    frame_accounting: Arc<ScreenFrameAccounting>,
    region_window: Option<Arc<RegionWindow>>,
}

unsafe impl Send for CapturerRebuildParams {}
unsafe impl Sync for CapturerRebuildParams {}

/// The display filter without hidden-sink exclusions, as `main` builds it.
/// Applying it needs no fresh shareable content, so it still works when a
/// refresh cannot get one.
struct FallbackFilter(arc::R<sc::ContentFilter>);

// Only handed to ScreenCaptureKit from the monitor task, never mutated.
unsafe impl Send for FallbackFilter {}
unsafe impl Sync for FallbackFilter {}

#[derive(Default)]
struct HiddenSinkExclusion {
    writers: Vec<sys::Pid>,
    windows: Vec<u32>,
    fallback: Option<FallbackFilter>,
}

impl HiddenSinkExclusion {
    fn new(writers: Vec<sys::Pid>, windows: &[arc::R<sc::Window>]) -> Self {
        Self {
            writers,
            windows: windows.iter().map(|window| window.id()).collect(),
            fallback: None,
        }
    }

    /// Watched while a window is excluded, so the exclusion can move off it
    /// once it is shown.
    fn watch(self) -> Option<HiddenSinkWatch> {
        (!self.windows.is_empty()).then(|| {
            let mut interval = tokio::time::interval(HIDDEN_SINK_WATCH_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            HiddenSinkWatch {
                exclusion: self,
                interval,
                retry: hidden_sink::Retry::default(),
            }
        })
    }
}

struct HiddenSinkWatch {
    exclusion: HiddenSinkExclusion,
    interval: tokio::time::Interval,
    retry: hidden_sink::Retry,
}

enum HiddenSinkMove {
    Waiting,
    Moved,
    /// A filter without hidden-sink exclusions is in place; nothing to watch.
    Released,
    NeedsFallback,
    Failed(anyhow::Error),
}

/// One watcher tick while an excluded window is shown or closed.
async fn move_hidden_sink_exclusion(
    params: &CapturerRebuildParams,
    capturer: &Capturer,
    watch: &mut HiddenSinkWatch,
) -> HiddenSinkMove {
    let attempt = match watch.retry.step() {
        hidden_sink::Step::Wait => return HiddenSinkMove::Waiting,
        hidden_sink::Step::Refresh => {
            match refresh_hidden_sink_filter(params, capturer, watch.exclusion.writers.clone())
                .await
            {
                Ok(next) if next.windows.is_empty() => HiddenSinkMove::Released,
                Ok(next) => {
                    // The filter excluding these windows is applied now, so they
                    // are what the watcher checks even if the fallback fails.
                    watch.exclusion.windows = next.windows;
                    if hidden_sink::any_shown_or_closed(&watch.exclusion.windows) {
                        // The window server and ScreenCaptureKit disagree on
                        // what is shown; never leave a shown window excluded.
                        HiddenSinkMove::NeedsFallback
                    } else {
                        HiddenSinkMove::Moved
                    }
                }
                Err(error) => HiddenSinkMove::Failed(error),
            }
        }
        hidden_sink::Step::Fallback => HiddenSinkMove::NeedsFallback,
    };
    let HiddenSinkMove::NeedsFallback = attempt else {
        return attempt;
    };
    let Some(fallback) = watch.exclusion.fallback.as_ref() else {
        return HiddenSinkMove::Failed(anyhow!("No filter without the hidden-sink exclusion"));
    };
    let Some(update) = capturer.update_content_filter(&fallback.0) else {
        return HiddenSinkMove::Failed(anyhow!("Screen capture stream was released"));
    };
    match update.await {
        Ok(()) => HiddenSinkMove::Released,
        Err(e) => HiddenSinkMove::Failed(anyhow!("Failed to update content filter: {e}")),
    }
}

async fn refresh_hidden_sink_filter(
    params: &CapturerRebuildParams,
    capturer: &Capturer,
    writers: Vec<sys::Pid>,
) -> anyhow::Result<HiddenSinkExclusion> {
    let shareable_content = sc::ShareableContent::current()
        .await
        .map_err(|e| anyhow!("Failed to get shareable content: {e}"))?;
    let (exclusion, update) = {
        let display = Display::from_id(&params.display_id)
            .ok_or_else(|| anyhow!("Display not found: {:?}", params.display_id))?;
        let windows = hidden_sink::off_screen_windows(&shareable_content, &writers, false);
        let exclusion = HiddenSinkExclusion::new(writers, &windows);
        let mut excluded_sc_windows = excluded_shareable_windows(
            &params.excluded_windows,
            params.hide_desktop_icons,
            &shareable_content,
            "hidden-sink",
        );
        excluded_sc_windows.extend(windows);
        let filter = display
            .raw_handle()
            .as_content_filter_excluding_windows(shareable_content, excluded_sc_windows)
            .ok_or_else(|| anyhow!("Failed to create content filter"))?;
        (exclusion, capturer.update_content_filter(&filter))
    };
    update
        .ok_or_else(|| anyhow!("Screen capture stream was released"))?
        .await
        .map_err(|e| anyhow!("Failed to update content filter: {e}"))?;
    Ok(exclusion)
}

/// `writers` are the apps already left out of System Audio; they stay left out.
async fn rebuild_capturer(
    params: &CapturerRebuildParams,
    mut writers: Vec<sys::Pid>,
) -> anyhow::Result<(Capturer, HiddenSinkExclusion)> {
    let shareable_content = sc::ShareableContent::current()
        .await
        .map_err(|e| anyhow!("Failed to get shareable content during restart: {e}"))?;

    let display = Display::from_id(&params.display_id)
        .ok_or_else(|| anyhow!("Display not found during restart: {:?}", params.display_id))?;

    let window = capturable_window(&params.config, &params.excluded_windows, "restart");
    let window_filter = window
        .map(|id| {
            window_content_filter(id, &shareable_content, "restart").ok_or_else(|| {
                anyhow!("Capture window {id} is gone; not falling back to the display")
            })
        })
        .transpose()?;
    let captures_window = window_filter.is_some();
    let crop_bounds = window
        .and_then(|id| current_window_crop(id, display.raw_handle().scale().unwrap_or(1.0)))
        .or(params.config.crop_bounds);

    let mut hidden_sink = HiddenSinkExclusion::default();
    let content_filter = match window_filter {
        Some(filter) => filter,
        None => {
            let mut excluded_sc_windows = excluded_shareable_windows(
                &params.excluded_windows,
                params.hide_desktop_icons,
                &shareable_content,
                "restart",
            );
            if params.system_audio && params.leave_out_hidden_sinks {
                for pid in hidden_sink::writers() {
                    if !writers.contains(&pid) {
                        writers.push(pid);
                    }
                }
                let windows = hidden_sink::off_screen_windows(&shareable_content, &writers, true);
                hidden_sink = HiddenSinkExclusion::new(writers, &windows);
                if !windows.is_empty() {
                    hidden_sink.fallback = display
                        .raw_handle()
                        .as_content_filter_excluding_windows(
                            shareable_content.clone(),
                            excluded_sc_windows.clone(),
                        )
                        .map(FallbackFilter);
                }
                excluded_sc_windows.extend(windows);
            }

            display
                .raw_handle()
                .as_content_filter_excluding_windows(shareable_content, excluded_sc_windows)
                .ok_or_else(|| anyhow!("Failed to create content filter during restart"))?
        }
    };

    let settings = stream_settings(
        &params.config,
        &params.video_info,
        params.system_audio,
        captures_window,
        crop_bounds,
    );

    let expected_width = params.video_info.width as usize;
    let expected_height = params.video_info.height as usize;

    let video_tx = params.video_tx.clone();
    let mut audio_tx = params.audio_tx.clone();
    let error_tx = params.error_tx.clone();

    let released = Arc::new(AtomicBool::new(false));
    let builder = scap_screencapturekit::Capturer::builder(content_filter, settings)
        .with_screen_status_samples()
        .with_output_sample_buf_cb({
            let released = released.clone();
            let video_frame_count = params.video_frame_counter.clone();
            let drop_counter = params.drop_counter.clone();
            let frame_scaler = params.frame_scaler.clone();
            let scaling_logged = params.scaling_logged.clone();
            let scaled_frame_count = params.scaled_frame_count.clone();
            let sys_audio_drop_counter = params.system_audio_drop_counter.clone();
            let sys_audio_frame_counter = params.system_audio_frame_counter.clone();
            let stall_health_tx = params.stall_health_tx.clone();
            let region_window = params.region_window.clone();
            let mut loss =
                CaptureLossTracker::new(params.config.fps, display, params.frame_accounting.clone());
            move |frame| {
                if released.load(atomic::Ordering::Relaxed) {
                    return;
                }
                let sample_buffer = frame.sample_buf();

                let mach_timestamp =
                    cm::Clock::convert_host_time_to_sys_units(sample_buffer.pts());
                let timestamp = Timestamp::MachAbsoluteTime(
                    cap_timestamp::MachAbsoluteTimestamp::new(mach_timestamp),
                );

                match &frame {
                    scap_screencapturekit::Frame::ScreenStatus(frame) => {
                        loss.status(frame);
                    }
                    scap_screencapturekit::Frame::Screen(frame) => {
                        let receipt = loss.frame(frame, mach_timestamp);
                        let carry = receipt.loss;
                        let Some(image_buf) = frame.image_buf() else {
                            loss.dropped(carry);
                            return;
                        };
                        if image_buf.height() == 0 || image_buf.width() == 0 {
                            loss.dropped(carry);
                            return;
                        }

                        let frame_width = image_buf.width();
                        let frame_height = image_buf.height();

                        let final_sample_buf =
                            if frame_width != expected_width || frame_height != expected_height {
                                let Ok(mut scaler_guard) = frame_scaler.lock() else {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                    loss.dropped(carry);
                                    return;
                                };

                                if scaler_guard.is_none() {
                                    *scaler_guard =
                                        FrameScaler::new(expected_width, expected_height);

                                    if scaler_guard.is_some() {
                                        info!(
                                            expected_width,
                                            expected_height,
                                            frame_width,
                                            frame_height,
                                            "Display configuration changed, scaling frames to match original dimensions"
                                        );
                                    } else {
                                        warn!(
                                            "Failed to create frame scaler, dropping mismatched frames"
                                        );
                                    }
                                    scaling_logged.store(true, atomic::Ordering::Relaxed);
                                }

                                let Some(scaler) = scaler_guard.as_ref() else {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                    loss.dropped(carry);
                                    return;
                                };

                                let Some(scaled) = scaler.scale_frame(sample_buffer) else {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                    loss.dropped(carry);
                                    return;
                                };

                                let count =
                                    scaled_frame_count.fetch_add(1, atomic::Ordering::Relaxed) + 1;
                                if count.is_multiple_of(300) {
                                    debug!(scaled_frames = count, "Scaling frames");
                                }

                                scaled
                            } else {
                                if scaling_logged.swap(false, atomic::Ordering::Relaxed) {
                                    let count =
                                        scaled_frame_count.swap(0, atomic::Ordering::Relaxed);
                                    info!(
                                        scaled_frames = count,
                                        "Display dimensions restored, resuming direct capture"
                                    );
                                    if let Ok(mut guard) = frame_scaler.lock() {
                                        *guard = None;
                                    }
                                }

                                    sample_buffer.retained()
                            };

                        let final_sample_buf = match &region_window {
                            Some(region) => {
                                let Some(frame) = region.frame(final_sample_buf) else {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                    loss.dropped(carry);
                                    return;
                                };
                                frame
                            }
                            None => final_sample_buf,
                        };

                        cap_fail::fail_ret!("screen_capture video frame skip");

                        video_frame_count.fetch_add(1, atomic::Ordering::Relaxed);

                        match output_pipeline::send_with_stall_budget_flume(
                            &video_tx,
                            VideoFrame {
                                sample_buf: final_sample_buf,
                                timestamp: region_window
                                    .as_ref()
                                    .map_or(timestamp, |region| region.stamped(mach_timestamp)),
                                capture: Some(receipt),
                            },
                            "screen-video",
                            &stall_health_tx,
                        ) {
                            output_pipeline::StallSendOutcome::Sent => {}
                            output_pipeline::StallSendOutcome::StalledAndDropped { .. } => {
                                drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                loss.dropped(carry);
                            }
                            output_pipeline::StallSendOutcome::Disconnected => {
                                drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                            }
                        }
                    }
                    scap_screencapturekit::Frame::Audio(_) => {
                        use ffmpeg::ChannelLayout;

                        cap_fail::fail_ret!("screen_capture audio frame skip");

                        let Some(audio_tx) = &mut audio_tx else {
                            return;
                        };

                        let Ok(buf_list) = sample_buffer.audio_buf_list::<2>() else {
                            warn!("Failed to extract audio buffer list from sample, dropping audio chunk");
                            return;
                        };
                        let Ok(slice) = buf_list.block().as_slice() else {
                            warn!("Failed to get audio buffer slice, dropping audio chunk");
                            return;
                        };

                        let mut frame = ffmpeg::frame::Audio::new(
                            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
                            sample_buffer.num_samples() as usize,
                            ChannelLayout::STEREO,
                        );
                        frame.set_rate(48_000);
                        let data_bytes_size = buf_list.list().buffers[0].data_bytes_size;
                        for i in 0..frame.planes() {
                            frame.data_mut(i).copy_from_slice(
                                &slice[i * data_bytes_size as usize
                                    ..(i + 1) * data_bytes_size as usize],
                            );
                        }

                        match output_pipeline::send_with_stall_budget_futures(
                            audio_tx,
                            AudioFrame::new(frame, timestamp),
                            "screen-system-audio",
                            &stall_health_tx,
                        ) {
                            output_pipeline::StallSendOutcome::Sent => {
                                sys_audio_frame_counter
                                    .fetch_add(1, atomic::Ordering::Relaxed);
                            }
                            output_pipeline::StallSendOutcome::StalledAndDropped { .. }
                            | output_pipeline::StallSendOutcome::Disconnected => {
                                sys_audio_drop_counter
                                    .fetch_add(1, atomic::Ordering::Relaxed);
                            }
                        }
                    }
                    _ => {}
                }
            }
        })
        .with_stop_with_err_cb({
            let video_frame_count = params.video_frame_counter.clone();
            move |_, err| {
                debug!(
                    "Capturer stopping after creating {} video frames",
                    video_frame_count.load(atomic::Ordering::Relaxed)
                );
                let _ = error_tx.send(err.retained());
            }
        });

    let capturer = Capturer::new(builder.build()?, crop_bounds, released);
    capturer.start().await?;
    Ok((capturer, hidden_sink))
}

pub struct SystemAudioSourceConfig(
    ChannelAudioSourceConfig,
    Capturer,
    broadcast::Receiver<arc::R<ns::Error>>,
    Arc<AtomicU64>,
    Arc<AtomicU64>,
    Arc<CapturerRebuildParams>,
    bool,
);

impl SystemAudioSourceConfig {
    /// The stream exists only for its audio, so no video source is there to
    /// rebuild it after a system stop: the track ends instead of waiting for a
    /// restart that never comes.
    pub fn standalone(mut self) -> Self {
        self.6 = true;
        self
    }
}

pub struct SystemAudioSource {
    inner: ChannelAudioSource,
    capturer: Capturer,
    cancel_token: CancellationToken,
}

impl output_pipeline::AudioSource for SystemAudioSource {
    type Config = SystemAudioSourceConfig;

    fn setup(
        config: Self::Config,
        tx: mpsc::Sender<AudioFrame>,
        ctx: &mut SetupCtx,
    ) -> impl Future<Output = anyhow::Result<Self>> + 'static
    where
        Self: Sized,
    {
        let SystemAudioSourceConfig(
            channel_config,
            capturer,
            mut error_rx,
            frame_counter,
            drop_counter,
            _rebuild_params,
            standalone,
        ) = config;

        let cancel_token = CancellationToken::new();
        let pipeline_cancel = ctx.stop_token();
        let stop_signal = ctx.stop_signal();
        let capturer_for_monitor = capturer.clone();

        ctx.tasks().spawn("system-audio", {
            let cancel = cancel_token.child_token();
            async move {
                let mut system_stop_count = 0u32;

                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        result = error_rx.recv() => {
                            match result {
                                Ok(err) => {
                                    let user_stopped = is_user_stop_error(err.as_ref());
                                    if user_stopped || is_capture_source_gone_error(err.as_ref()) {
                                        capturer_for_monitor.mark_stopped();
                                        if user_stopped {
                                            info!(
                                                "Screen capture audio stream stopped from macOS sharing controls"
                                            );
                                        } else {
                                            warn!(
                                                "Screen capture audio stream ended because its capture source disappeared"
                                            );
                                        }
                                        stop_signal.mark_user_stopped();
                                        pipeline_cancel.cancel();
                                        break;
                                    }
                                    if is_system_stop_error(err.as_ref()) && standalone {
                                        capturer_for_monitor.mark_stopped();
                                        warn!("System audio stream stopped by the system; ending the audio-only recording");
                                        stop_signal.mark_user_stopped();
                                        pipeline_cancel.cancel();
                                        break;
                                    }
                                    if is_system_stop_error(err.as_ref()) {
                                        system_stop_count += 1;
                                        if system_stop_count > MAX_CAPTURE_RESTARTS {
                                            capturer_for_monitor.mark_stopped();
                                            warn!("Screen capture audio stream stopped by the system (exhausted restarts)");
                                            return Err(anyhow!(system_stop_message()));
                                        }
                                        warn!(
                                            system_stop_count,
                                            "Screen capture audio stream stopped by system, waiting for restart"
                                        );
                                        tokio::time::sleep(RESTART_DELAY + Duration::from_secs(1)).await;
                                        continue;
                                    }
                                    capturer_for_monitor.mark_stopped();
                                    return Err(anyhow!("{err}"));
                                }
                                Err(broadcast::error::RecvError::Closed) => break,
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            }
                        }
                    }
                }

                Ok(())
            }
        });

        let stats_cancel = cancel_token.clone();
        tokio::spawn(
            async move {
                let mut last_log = Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    let captured = frame_counter.load(atomic::Ordering::Relaxed);
                    let dropped = drop_counter.load(atomic::Ordering::Relaxed);

                    if dropped > 0 {
                        let total = captured + dropped;
                        let drop_pct = if total > 0 {
                            100.0 * dropped as f64 / total as f64
                        } else {
                            0.0
                        };

                        if last_log.elapsed() >= Duration::from_secs(5) {
                            warn!(
                                captured = captured,
                                dropped = dropped,
                                drop_pct = format!("{:.1}%", drop_pct),
                                "System audio dropping frames due to full channel"
                            );
                            last_log = Instant::now();
                        }
                    } else if captured > 0 {
                        debug!(captured = captured, "System audio frames captured");
                    }
                }
            }
            .with_cancellation_token_owned(stats_cancel)
            .in_current_span(),
        );

        ChannelAudioSource::setup(channel_config, tx, ctx).map({
            let cancel_token = cancel_token.clone();
            move |v| {
                v.map(|source| Self {
                    inner: source,
                    capturer,
                    cancel_token,
                })
            }
        })
    }

    async fn start(&mut self) -> anyhow::Result<()> {
        self.capturer.start().await?;

        Ok(())
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        self.cancel_token.cancel();
        self.capturer.stop().await?;

        Ok(())
    }

    fn audio_info(&self) -> AudioInfo {
        self.inner.audio_info()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_mode_queries_require_a_gap_consumer() {
        let replay = |accounting: &ScreenFrameAccounting| {
            let mut gaps = CaptureGapCounter::for_display(30, 120.0);
            let mut reads = 0;
            let mut skipped = 0;
            for tick in (1..=120u64).filter(|tick| !matches!(tick, 90 | 91)) {
                skipped += CaptureLossTracker::display_gap(
                    accounting,
                    &mut gaps,
                    tick * 1_000_000_000 / 30,
                    || {
                        reads += 1;
                        120.0
                    },
                );
            }
            (reads, skipped)
        };
        let accounting = ScreenFrameAccounting::default();
        let quiet = || tracing::subscriber::NoSubscriber::default();
        let debug = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(std::io::sink)
            .finish();
        let observed = tracing::subscriber::with_default(debug, || replay(&accounting));
        assert!(observed.0 > 1);
        assert_eq!(observed.1, 2);
        tracing::subscriber::with_default(quiet(), || {
            assert_eq!(replay(&accounting), (0, 0));
            let mut gaps = CaptureGapCounter::for_display(30, 120.0);
            for tick in 1..=60 {
                gaps.complete(tick * 1_000_000_000 / 30);
            }
            assert_eq!(
                CaptureLossTracker::display_gap(
                    &accounting,
                    &mut gaps,
                    3_000_000_000,
                    || unreachable!()
                ),
                0
            );
            accounting.attach();
            assert_eq!(
                CaptureLossTracker::display_gap(&accounting, &mut gaps, 4_000_000_000, || 120.0),
                0
            );
            assert_eq!(replay(&accounting), observed);
        });
    }

    #[test]
    fn screen_callback_rejects_conflicting_source_clocks() {
        let end = 1_000_000_000u64;
        let info = cidre::mach::TimeBaseInfo::new();
        let ago = |ms: u64| end - (ms * 1_000_000 * u64::from(info.denom)) / u64::from(info.numer);
        for (pts, display) in [(ago(49), ago(1)), (ago(1), ago(49))] {
            let mut previous = Some(ago(200));
            let sample = scap_screencapturekit::ScreenFrameInfo {
                status: Some(sc::FrameStatus::Complete),
                display_time: Some(display),
            };
            assert_eq!(
                CaptureLossTracker::callback_age(
                    &mut previous,
                    sample,
                    pts,
                    end,
                    u64::from(info.numer),
                    u64::from(info.denom)
                ),
                None
            );
        }
    }

    #[test]
    fn screen_callback_needs_a_fresh_pair_of_complete_samples() {
        use scap_screencapturekit::ScreenFrameInfo;
        let mut previous = None;
        let mut age = |display, pts, status| {
            CaptureLossTracker::callback_age(
                &mut previous,
                ScreenFrameInfo {
                    display_time: display,
                    status,
                },
                pts,
                10_000_000_000,
                1,
                1,
            )
        };
        let complete = Some(sc::FrameStatus::Complete);
        assert_eq!(age(Some(1), 1, complete), None);
        assert!(age(Some(2), 2, complete).unwrap() > Duration::from_millis(50));
        assert_eq!(age(Some(2), 3, complete), None);
        for (display, pts, status) in [
            (None, 3, complete),
            (Some(3), 0, complete),
            (Some(0), 3, complete),
            (Some(4), 4, None),
            (Some(5), 5, Some(sc::FrameStatus::Idle)),
            (Some(6), 10_000_000_001, complete),
            (Some(10_000_000_001), 6, complete),
        ] {
            assert_eq!(age(display, pts, status), None);
            assert_eq!(age(Some(7), 7, complete), None);
        }
        assert_eq!(age(Some(8), 10_000_000_000, complete), None);
        assert_eq!(age(Some(9_999_999_999), 9, complete), None);
        assert_eq!(age(Some(9_999_999_998), 9_999_999_998, complete), None);
        assert_eq!(
            age(Some(10_000_000_000), 10_000_000_000, complete),
            Some(Duration::ZERO)
        );
    }

    fn window_id(id: &str) -> WindowId {
        id.parse().unwrap()
    }

    fn window_config(window: Option<WindowId>) -> Config {
        Config {
            display: "1".parse().unwrap(),
            crop_bounds: None,
            fps: 60,
            show_cursor: true,
            window,
            region_window: None,
        }
    }

    fn window_crop(
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale: f64,
    ) -> super::super::CropBounds {
        super::super::even_pixel_crop(
            LogicalBounds::new(LogicalPosition::new(x, y), LogicalSize::new(width, height)),
            scale,
        )
    }

    fn rect(rect: cg::Rect) -> (f64, f64, f64, f64) {
        (
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        )
    }

    #[test]
    fn focus_reads_the_whole_window_from_its_top_left() {
        let crop = window_crop(100., 50., 920., 436., 1.0);
        assert_eq!(rect(source_rect(true, crop)), (0., 0., 920., 436.));
        assert_eq!(rect(source_rect(false, crop)), (100., 50., 920., 436.));
    }

    #[test]
    fn focus_reads_as_many_pixels_as_a_screen_region_at_every_scale() {
        for (scale, width, height) in [
            (1.0, 701., 461.),
            (2.0, 845., 753.5),
            (1.5, 1280., 800.),
            (2.0, 1512., 949.),
        ] {
            let crop = window_crop(37., 25., width, height, scale);
            let (_, _, focus_width, focus_height) = rect(source_rect(true, crop));
            let (_, _, region_width, region_height) = rect(source_rect(false, crop));
            assert_eq!((focus_width, focus_height), (region_width, region_height));
            assert!(width - focus_width < 2. / scale, "{scale}x {width} pt wide");
            assert!(
                height - focus_height < 2. / scale,
                "{scale}x {height} pt tall"
            );
        }
    }

    #[test]
    fn focus_reads_a_partly_offscreen_window_from_its_top_left() {
        let crop = window_crop(-1440., -120., 1440., 900., 2.0);
        assert_eq!(rect(source_rect(true, crop)), (0., 0., 1440., 900.));
    }

    #[tokio::test]
    #[ignore = "requires Screen Recording permission and visible Finder desktop icons"]
    async fn desktop_icon_filter_keeps_other_windows_and_existing_exclusions() {
        let content = sc::ShareableContent::current().await.unwrap();
        assert!(excluded_shareable_windows(&[], false, &content, "initial").is_empty());

        let icons = excluded_shareable_windows(&[], true, &content, "initial");
        assert!(!icons.is_empty());
        for icon in &icons {
            assert_eq!(
                icon.window_layer(),
                cg::WindowLevel::DESKTOP_ICON.0 as isize
            );
            assert!(icon.owning_app().unwrap().bundle_id().as_ref() == "com.apple.finder");
        }

        let other = content
            .windows()
            .iter()
            .find(|window| window.window_layer() == 0)
            .expect("a regular window")
            .id();
        let configured = [
            window_id(&other.to_string()),
            window_id(&icons[0].id().to_string()),
        ];
        for phase in ["hidden-sink", "restart"] {
            let excluded = excluded_shareable_windows(&configured, true, &content, phase);
            assert_eq!(excluded.len(), icons.len() + 1);
            assert!(excluded.iter().any(|window| window.id() == other));
            for icon in &icons {
                assert!(excluded.iter().any(|window| window.id() == icon.id()));
            }
        }
    }

    #[test]
    fn initial_capture_uses_window_filter_for_non_excluded_window() {
        let config = window_config(Some(window_id("247")));
        let excluded = vec![window_id("12"), window_id("99")];

        assert_eq!(
            capturable_window(&config, &excluded, "initial"),
            Some(&window_id("247"))
        );
    }

    #[test]
    fn initial_capture_keeps_excluded_window_on_display_path() {
        let config = window_config(Some(window_id("247")));
        let excluded = vec![window_id("12"), window_id("247")];

        assert_eq!(capturable_window(&config, &excluded, "initial"), None);
    }

    #[test]
    fn restart_capture_keeps_excluded_window_on_display_path() {
        let config = window_config(Some(window_id("247")));
        let excluded = vec![window_id("247")];
        let (restart_config, restart_excluded) = (config.clone(), excluded.clone());

        assert_eq!(
            capturable_window(&restart_config, &restart_excluded, "restart"),
            None
        );
    }

    #[test]
    fn restart_capture_uses_window_filter_for_non_excluded_window() {
        let config = window_config(Some(window_id("247")));
        let excluded = vec![window_id("12")];
        let (restart_config, restart_excluded) = (config.clone(), excluded.clone());

        assert_eq!(
            capturable_window(&restart_config, &restart_excluded, "restart"),
            Some(&window_id("247"))
        );
    }

    #[test]
    fn only_a_window_filter_is_watched_for_its_window_closing() {
        let config = window_config(Some(window_id("247")));

        assert_eq!(
            window_to_watch(&config, &[window_id("12")]),
            Some(window_id("247"))
        );
        assert_eq!(window_to_watch(&config, &[window_id("247")]), None);
        assert_eq!(window_to_watch(&window_config(None), &[]), None);
    }

    #[test]
    fn a_window_the_window_server_does_not_know_is_gone() {
        let unknown = window_id("4294967294");
        assert!(window_is_gone(&unknown));
        let window = scap_targets::Window::from_id_direct(&unknown).unwrap();
        assert_eq!(
            WatchedWindow::of(*window.raw_handle()).sighting(false),
            Some(WindowSighting::Closed)
        );
        if let Some(shown) = scap_targets::Window::list().into_iter().next() {
            assert!(!window_is_gone(&shown.id()));
        }
    }

    #[test]
    fn a_window_not_shown_is_sighted_by_why_it_is_not() {
        use scap_targets::platform::{WindowListing, WindowSpace};
        let sighted = |put_away, away, space| {
            window_sighting(WindowListing::NotShown, false, put_away, away, space)
        };

        assert_eq!(sighted(true, false, None), Some(WindowSighting::PutAway));
        assert_eq!(
            sighted(false, false, Some(WindowSpace::Showing)),
            Some(WindowSighting::Unshown)
        );
        for space in [WindowSpace::Elsewhere, WindowSpace::Between] {
            assert_eq!(
                sighted(false, false, Some(space)),
                Some(WindowSighting::Present)
            );
            // Away already and still not shown: a change of Space is no return.
            assert_eq!(
                sighted(false, true, Some(space)),
                Some(WindowSighting::Unshown)
            );
        }
        assert_eq!(sighted(false, false, None), None);
        assert_eq!(
            sighted(false, true, None),
            Some(WindowSighting::Unshown),
            "a window not shown at the start of a segment, or still away"
        );
    }

    #[test]
    fn a_shown_window_is_listed_on_every_second_check_and_read_cheaply_between() {
        use scap_targets::platform::WindowListing::{Closed, NotShown, Shown};
        use std::cell::Cell;

        let shown = Shown {
            alpha: 1.0,
            area: 568_800.0,
        };
        let listed = Cell::new(0u32);
        let read = |checks: &mut u32, shown_alpha, listing| {
            read_window(
                checks,
                || shown_alpha,
                || {
                    listed.set(listed.get() + 1);
                    Some(listing)
                },
            )
        };

        let mut checks = 1;
        assert_eq!(
            read(&mut checks, Some(0.8), shown),
            Some(WindowReading::ShownAt(0.8))
        );
        assert_eq!(
            read(&mut checks, Some(0.8), shown),
            Some(WindowReading::Listed(shown))
        );
        for _ in 0..200 {
            assert!(read(&mut checks, Some(1.0), shown).is_some());
        }
        assert_eq!(listed.replace(0), 101);

        // What the cheap read cannot say, the listing does, at every check.
        for listing in [NotShown, Closed, NotShown, NotShown] {
            assert_eq!(
                read(&mut checks, None, listing),
                Some(WindowReading::Listed(listing))
            );
        }
        assert_eq!(listed.replace(0), 4);

        // Without the cheap read at all it is the listing every time.
        for _ in 0..50 {
            assert_eq!(
                read(&mut checks, None, shown),
                Some(WindowReading::Listed(shown))
            );
        }
        assert_eq!(listed.replace(0), 50);
    }

    #[test]
    fn a_window_resized_is_not_one_being_minimized() {
        let (mut usual, mut last) = (1000.0, 1000.0);
        let mut shown = |area| minimizing(&mut usual, &mut last, area);

        for area in [1000.0, 800.0, 500.0, 300.0, 300.0] {
            assert!(!shown(area), "resized to {area}");
        }
        for area in [60.0, 20.0, 5.0] {
            assert!(shown(area), "minimizing at {area}");
        }
        assert!(!shown(100.0));
        assert!(!shown(4000.0));
        assert!(!shown(4000.0));
        assert!(shown(900.0));
        assert!(
            !shown(900.0),
            "a window that jumped to a small size and stays"
        );
        assert!(!shown(300.0));
    }

    fn sighted_at(usual: f64, alphas: &[f64]) -> Vec<WindowSighting> {
        use scap_targets::platform::WindowListing;
        let mut last = usual;
        alphas
            .iter()
            .map(|&alpha| {
                let shown = shown_at(usual, last, alpha);
                last = alpha;
                window_sighting(
                    WindowListing::Shown { alpha, area: 1.0 },
                    shown,
                    false,
                    false,
                    None,
                )
                .unwrap()
            })
            .collect()
    }

    #[test]
    fn a_window_fading_out_is_seen_to_fade_under_nine_tenths_and_is_away_under_one() {
        use WindowSighting::{Fading, Present, PutAway};
        assert_eq!(
            sighted_at(1.0, &[1.0, 0.95, 0.84, 0.45, 0.13, 0.05, 0.0, 0.0]),
            [
                Present, Present, Fading, Fading, Fading, PutAway, PutAway, PutAway
            ]
        );
        assert_eq!(sighted_at(1.0, &[1.0, 0.57]), [Present, Fading]);
        assert_eq!(
            sighted_at(0.8, &[0.8, 0.73, 0.7]),
            [Present, Present, Fading]
        );
    }

    #[test]
    fn a_window_that_dims_and_stays_is_shown_again_at_the_second_check() {
        use WindowSighting::{Fading, Present, PutAway};
        assert_eq!(
            sighted_at(1.0, &[1.0, 0.7, 0.7, 0.7, 0.7]),
            [Present, Fading, Present, Present, Present]
        );
        assert_eq!(
            sighted_at(1.0, &[1.0, 0.85, f64::from(0.85f32), 0.85]),
            [Present, Fading, Present, Present]
        );
        assert_eq!(
            sighted_at(1.0, &[1.0, 0.8, 0.7, 0.7, 1.0]),
            [Present, Fading, Fading, Present, Present]
        );
        assert_eq!(
            sighted_at(1.0, &[0.7, 0.7, 0.3, 0.05, 0.05]),
            [Fading, Present, Fading, PutAway, PutAway]
        );
    }

    #[test]
    fn a_window_fading_back_in_is_fading_until_it_is_nearly_whole_or_stops_rising() {
        use WindowSighting::{Fading, Present, PutAway};
        assert_eq!(
            sighted_at(1.0, &[0.0, 0.2, 0.6, 0.95, 1.0]),
            [PutAway, Fading, Fading, Present, Present]
        );
        assert_eq!(
            sighted_at(1.0, &[0.0, 0.3, 0.5, 0.5]),
            [PutAway, Fading, Fading, Present]
        );
    }

    #[test]
    fn a_window_not_shown_at_the_start_has_the_alpha_it_comes_to_rest_at() {
        let away = |alphas: &[f64]| -> Vec<bool> {
            let (mut usual, mut last) = (None, 0.0);
            alphas
                .iter()
                .map(|&alpha| {
                    usual = usual_alpha(usual, last, alpha);
                    let shown = shown_at(usual.unwrap_or(1.0), last, alpha);
                    last = alpha;
                    shown != WindowSighting::Present
                })
                .collect()
        };
        assert_eq!(away(&[0.0, 0.3, 0.7, 1.0]), [true, true, true, false]);
        assert_eq!(away(&[0.85, 0.85, 0.85]), [true, false, false]);
        assert_eq!(away(&[0.05, 0.05, 0.05]), [true, false, false]);
        assert_eq!(away(&[1.0, 1.0]), [false, false]);
    }

    #[test]
    fn a_window_at_its_usual_alpha_is_never_away() {
        use scap_targets::platform::WindowListing;
        assert!(
            sighted_at(1.0, &[1.0; 2400])
                .iter()
                .all(|sighting| *sighting == WindowSighting::Present)
        );
        assert!(
            sighted_at(0.6, &[0.6, 0.6, 0.58, 0.6, 0.55, 0.6])
                .iter()
                .all(|sighting| *sighting == WindowSighting::Present)
        );
        assert_eq!(
            window_sighting(
                WindowListing::Closed,
                WindowSighting::Present,
                false,
                false,
                None
            ),
            Some(WindowSighting::Closed)
        );
    }

    fn region_window(frame_size: (usize, usize)) -> RegionWindow {
        let window = scap_targets::Window::from_id_direct(&window_id("4294967294")).unwrap();
        RegionWindow::watching(
            WatchedWindow::of(*window.raw_handle()),
            WindowGate::default(),
            frame_size,
            Duration::from_secs(1) / 30,
        )
    }

    fn luma_of(sample_buf: &cm::SampleBuf) -> u8 {
        let mut pixel_buf = sample_buf.image_buf().unwrap().retained();
        let flags = cv::pixel_buffer::LockFlags::READ_ONLY;
        unsafe {
            pixel_buf.lock_base_addr(flags).result().unwrap();
            let luma = *pixel_buf.plane_base_address(0);
            pixel_buf.unlock_lock_base_addr(flags).result().unwrap();
            luma
        }
    }

    /// Capture delivers no frame on a still screen, so the watcher records
    /// the black frame when the window goes. When the window is seen again
    /// the picture comes back a margin later, with the last frame captured
    /// since the window was last found away.
    #[tokio::test]
    async fn a_returning_window_shows_the_last_frame_captured_a_margin_after_it_was_seen() {
        let region = region_window((320, 180));
        let mut watch = WindowWatch::new(region.gate.clone());
        let (video_tx, video_rx) = flume::bounded(4);
        let source = BlackFrame::new(320, 180).unwrap();
        let captured = |value: u8, host_secs: f64| {
            let mut pixel_buf = source.pixel_buf.retained();
            let flags = cv::pixel_buffer::LockFlags::DEFAULT;
            unsafe {
                pixel_buf.lock_base_addr(flags).result().unwrap();
                *pixel_buf.plane_base_address(0).cast_mut() = value;
                pixel_buf.unlock_lock_base_addr(flags).result().unwrap();
            }
            source.at(cm::Time::with_secs(host_secs, 1000)).unwrap()
        };
        let recorded = |value: u8, host_secs: f64| {
            region
                .frame(captured(value, host_secs))
                .map(|frame| luma_of(&frame))
        };
        let watcher_recorded = || {
            let frame: Option<VideoFrame> = video_rx.try_recv().ok();
            frame.map(|frame| {
                assert!(frame.capture.is_none());
                luma_of(&frame.sample_buf)
            })
        };

        assert_eq!(recorded(200, 10.0), Some(200));
        region.show_held(10.1, &video_tx);
        assert_eq!(watcher_recorded(), None);

        let gone = watch.sighted(Some(WindowSighting::PutAway), true);
        assert_eq!(gone.turned, Some(Picture::Black));
        assert!(region.record_black(&video_tx));
        assert_eq!(watcher_recorded(), Some(16));
        assert_eq!(recorded(90, 19.9), Some(16));
        region.show_held(19.95, &video_tx);
        assert_eq!(watcher_recorded(), None);

        region.away_at(19.95);
        region.checking_at(20.0);
        let back = watch.sighted(Some(WindowSighting::Present), true);
        assert_eq!(back.turned, Some(Picture::Screen));
        assert_eq!(recorded(91, 20.01), Some(16));
        region.show_held(20.02, &video_tx);
        assert_eq!(watcher_recorded(), None);
        region.show_held(20.1, &video_tx);
        assert_eq!(watcher_recorded(), None);
        region.show_held(20.15, &video_tx);
        assert_eq!(watcher_recorded(), Some(91));
        region.show_held(20.2, &video_tx);
        assert_eq!(watcher_recorded(), None);

        assert_eq!(recorded(92, 20.02), Some(92), "late, but of the window");
        assert_eq!(recorded(93, 19.9), Some(16), "of what was behind it");

        assert_eq!(recorded(120, 20.25), Some(120));
        region.show_held(20.3, &video_tx);
        assert_eq!(watcher_recorded(), None);
    }

    /// On a still screen the frame of the window coming back is the last one
    /// there is, and it is captured before the check that sees the window.
    #[tokio::test]
    async fn a_window_back_between_two_checks_on_a_still_screen_is_shown() {
        let region = region_window((320, 180));
        let mut watch = WindowWatch::new(region.gate.clone());
        let (video_tx, video_rx) = flume::bounded(4);
        let source = BlackFrame::new(320, 180).unwrap();

        watch.sighted(Some(WindowSighting::PutAway), true);
        region.away_at(19.95);
        assert!(
            region
                .frame(source.at(cm::Time::with_secs(19.98, 1000)).unwrap())
                .is_some()
        );
        region.checking_at(20.0);
        watch.sighted(Some(WindowSighting::Present), true);
        region.show_held(20.1, &video_tx);
        assert!(
            video_rx.try_recv().is_err(),
            "a newer frame can still be on its way"
        );
        region.show_held(20.15, &video_tx);
        assert!(video_rx.try_recv().is_ok());
    }

    /// A window that only dims on a still screen: its last frame came before
    /// the check that saw the change, or waits while the picture is held.
    #[tokio::test]
    async fn a_dimmed_window_on_a_still_screen_keeps_its_picture() {
        let region = region_window((320, 180));
        let mut watch = WindowWatch::new(region.gate.clone());
        let (video_tx, video_rx) = flume::bounded(4);
        let source = BlackFrame::new(320, 180).unwrap();
        let captured = |host_secs: f64| source.at(cm::Time::with_secs(host_secs, 1000)).unwrap();

        assert!(region.frame(captured(19.98)).is_some());
        let dimming = watch.sighted(Some(WindowSighting::Fading), true);
        assert_eq!(dimming.turned, None);
        assert!(region.frame(captured(20.01)).is_none());
        region.show_held(20.0, &video_tx);
        assert!(video_rx.try_recv().is_err());

        let rested = watch.sighted(Some(WindowSighting::Present), true);
        assert_eq!(rested.turned, None);
        region.show_held(20.05, &video_tx);
        assert!(video_rx.try_recv().is_ok());
        assert!(region.frame(captured(20.06)).is_some());
    }

    #[test]
    fn a_frame_that_arrives_behind_a_newer_one_is_stamped_after_it() {
        let region = region_window((320, 180));
        assert_eq!(region.stamp(1_000), 1_000);
        assert_eq!(region.stamp(2_000), 2_000);
        assert_eq!(region.stamp(1_500), 2_001);
        assert_eq!(region.stamp(1_600), 2_002);
        assert_eq!(region.stamp(3_000), 3_000);
    }

    /// The last frame captured while the window was away shows what was
    /// behind it. It is never recorded when the window comes back.
    #[tokio::test]
    async fn a_frame_held_from_while_the_window_was_away_is_never_shown() {
        let region = region_window((320, 180));
        let mut watch = WindowWatch::new(region.gate.clone());
        let (video_tx, video_rx) = flume::bounded(4);
        let source = BlackFrame::new(320, 180).unwrap();
        let captured = |host_secs: f64| source.at(cm::Time::with_secs(host_secs, 1000)).unwrap();

        watch.sighted(Some(WindowSighting::PutAway), true);
        assert!(region.frame(captured(19.99)).is_some());
        assert!(region.holding.load(atomic::Ordering::Acquire));
        region.away_at(20.0);
        region.checking_at(20.0);
        watch.sighted(Some(WindowSighting::Present), true);
        region.show_held(20.15, &video_tx);
        assert!(video_rx.try_recv().is_err());
        assert!(!region.holding.load(atomic::Ordering::Acquire));
        region.show_held(20.2, &video_tx);
        assert!(video_rx.try_recv().is_err());

        let shown = region.frame(captured(21.0)).unwrap();
        assert_eq!(shown.pts().as_secs(), 21.0);
    }

    #[test]
    fn a_black_frame_is_black_all_over_at_the_time_it_is_given() {
        let black = BlackFrame::new(320, 180)
            .unwrap()
            .at(cm::Time::new(42, 60))
            .unwrap();
        assert_eq!((black.pts().value, black.pts().scale), (42, 60));

        let mut pixel_buf = black.image_buf().unwrap().retained();
        assert_eq!((pixel_buf.width(), pixel_buf.height()), (320, 180));
        let flags = cv::pixel_buffer::LockFlags::READ_ONLY;
        unsafe {
            pixel_buf.lock_base_addr(flags).result().unwrap();
            for (plane, value, row_bytes) in [(0, 16u8, 320), (1, 128u8, 320)] {
                let stride = pixel_buf.plane_bytes_per_row(plane);
                for row in 0..pixel_buf.plane_height(plane) {
                    let bytes = std::slice::from_raw_parts(
                        pixel_buf.plane_base_address(plane).add(row * stride),
                        row_bytes,
                    );
                    assert!(
                        bytes.iter().all(|byte| *byte == value),
                        "plane {plane} row {row}"
                    );
                }
            }
            pixel_buf.unlock_lock_base_addr(flags).result().unwrap();
        }
    }

    /// A window filter never reports that its window closed, so the monitor
    /// polls for it; an id the window server does not know counts as closed.
    #[test]
    fn a_window_the_window_server_does_not_list_counts_as_closed() {
        assert!(!recorded_window_exists(&window_id("4294967294")));
    }

    #[test]
    fn only_no_capture_source_counts_as_the_source_disappearing() {
        let sc_domain = || sc::error::domain().to_string();

        assert!(is_capture_source_gone(sc_domain(), -3815));
        assert!(!is_capture_source_gone(sc_domain(), -3817));
        assert!(!is_capture_source_gone(sc_domain(), -3821));
        assert!(!is_capture_source_gone(sc_domain(), -3811));
        assert!(!is_capture_source_gone(
            "NSCocoaErrorDomain".to_string(),
            -3815
        ));
    }

    #[test]
    fn non_window_targets_never_use_window_filter() {
        let config = window_config(None);

        assert_eq!(capturable_window(&config, &[], "initial"), None);
        assert_eq!(capturable_window(&config, &[], "restart"), None);
    }

    #[derive(Clone, Default)]
    struct StreamProbe {
        stop_requests: Arc<atomic::AtomicUsize>,
        freed: Arc<AtomicBool>,
    }

    impl StreamProbe {
        fn stop_requests(&self) -> usize {
            self.stop_requests.load(atomic::Ordering::Acquire)
        }

        fn freed(&self) -> bool {
            self.freed.load(atomic::Ordering::Acquire)
        }
    }

    struct TestStream {
        acknowledgement: Mutex<Option<StreamReply>>,
        probe: StreamProbe,
        hold_free: Option<std::sync::mpsc::Receiver<()>>,
    }

    impl CaptureStream for TestStream {
        fn request_start(&self) -> StreamReply {
            futures::future::ready(Ok(())).boxed()
        }

        fn request_stop(&self) -> StreamReply {
            self.probe
                .stop_requests
                .fetch_add(1, atomic::Ordering::AcqRel);
            self.acknowledgement
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(never_acknowledged)
        }

        fn update_cfg(&self, _: &sc::StreamCfg) -> StreamReply {
            futures::future::ready(Ok(())).boxed()
        }

        fn update_content_filter(&self, _: &sc::ContentFilter) -> StreamReply {
            futures::future::ready(Ok(())).boxed()
        }
    }

    impl Drop for TestStream {
        fn drop(&mut self) {
            if let Some(hold) = self.hold_free.take() {
                hold.recv().ok();
            }
            self.probe.freed.store(true, atomic::Ordering::Release);
        }
    }

    fn acknowledged_after(delay: Duration) -> StreamReply {
        async move {
            tokio::time::sleep(delay).await;
            Ok(())
        }
        .boxed()
    }

    fn acknowledged_on(signal: tokio::sync::oneshot::Receiver<()>) -> StreamReply {
        async move {
            signal.await.ok();
            Ok(())
        }
        .boxed()
    }

    fn never_acknowledged() -> StreamReply {
        futures::future::pending().boxed()
    }

    fn test_capturer(
        acknowledgement: StreamReply,
        hold_free: Option<std::sync::mpsc::Receiver<()>>,
    ) -> (Capturer, StreamProbe) {
        let probe = StreamProbe::default();
        let capturer = Capturer::new(
            TestStream {
                acknowledgement: Mutex::new(Some(acknowledgement)),
                probe: probe.clone(),
                hold_free,
            },
            None,
            Arc::new(AtomicBool::new(false)),
        );
        (capturer, probe)
    }

    fn gate_closed(capturer: &Capturer) -> bool {
        capturer.stream.released.load(atomic::Ordering::Relaxed)
    }

    fn holds_stream(capturer: &Capturer) -> bool {
        capturer.stream.call(|_| ()).is_some()
    }

    /// The upper bounds below say "bounded", not "fast": a runner that stalls
    /// for seconds must not break them. The lower bounds and the counts are
    /// what the tests assert.
    const STALLED_RUNNER: Duration = Duration::from_secs(30);

    #[tokio::test(start_paused = true)]
    async fn an_acknowledged_stop_keeps_the_stream_and_adds_no_wait() {
        let (log, _guard) = stop_stall::CapturedLog::start();
        let delay = Duration::from_millis(40);
        let (capturer, probe) = test_capturer(acknowledged_after(delay), None);
        capturer.start().await.unwrap();

        let asked = tokio::time::Instant::now();
        capturer.stop().await.unwrap();
        let took = asked.elapsed();

        assert!(
            took >= delay && took < delay + Duration::from_millis(2),
            "stop took {took:?}"
        );
        assert!(holds_stream(&capturer));
        assert!(!gate_closed(&capturer));
        assert!(!probe.freed());
        assert_eq!(log.count(stop_stall::UNACKNOWLEDGED), 0);

        capturer.clone().stop().await.unwrap();
        assert_eq!(probe.stop_requests(), 1);
    }

    #[tokio::test]
    async fn an_unacknowledged_stop_releases_the_stream_at_the_limit() {
        let (log, _guard) = stop_stall::CapturedLog::start();
        let (capturer, probe) = test_capturer(never_acknowledged(), None);
        let other_holder = capturer.clone();
        capturer.start().await.unwrap();

        let asked = Instant::now();
        capturer
            .stop_within(STREAM_STOP_ACK_LIMIT, STALLED_RUNNER)
            .await
            .unwrap();
        let took = asked.elapsed();

        assert!(took >= STREAM_STOP_ACK_LIMIT, "stop took {took:?}");
        assert!(
            took < STREAM_STOP_ACK_LIMIT + STALLED_RUNNER,
            "stop took {took:?}"
        );
        assert!(probe.freed());
        assert!(gate_closed(&other_holder));
        assert!(!holds_stream(&other_holder));
        assert_eq!(log.count(stop_stall::UNACKNOWLEDGED), 1);
        assert_eq!(log.count("released the stream"), 1);

        other_holder.stop().await.unwrap();
        assert_eq!(probe.stop_requests(), 1);
        assert!(other_holder.start().await.is_err());
    }

    /// The acknowledgement is sent 50 ms after the stop gave up on it and the
    /// stream was freed.
    #[tokio::test]
    async fn an_acknowledgement_just_after_the_limit_is_harmless() {
        let (log, _guard) = stop_stall::CapturedLog::start();
        let (acknowledge, acknowledged) = tokio::sync::oneshot::channel();
        let (capturer, probe) = test_capturer(acknowledged_on(acknowledged), None);
        capturer.start().await.unwrap();

        let asked = Instant::now();
        let late_acknowledgement = async {
            while !probe.freed() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            acknowledge.send(()).is_err()
        };
        let (stopped, nobody_waited) = tokio::join!(
            capturer.stop_within(STREAM_STOP_ACK_LIMIT, STALLED_RUNNER),
            late_acknowledgement
        );
        let took = asked.elapsed();

        stopped.unwrap();
        assert!(nobody_waited);
        assert!(took >= STREAM_STOP_ACK_LIMIT, "stop took {took:?}");
        assert!(probe.freed());

        capturer.stop().await.unwrap();
        assert_eq!(probe.stop_requests(), 1);
        assert_eq!(log.count(stop_stall::UNACKNOWLEDGED), 1);
    }

    #[tokio::test]
    async fn a_release_that_does_not_finish_keeps_the_stop_unconfirmed() {
        let (log, _guard) = stop_stall::CapturedLog::start();
        let (hold, held) = std::sync::mpsc::channel();
        let (capturer, probe) = test_capturer(never_acknowledged(), Some(held));
        let release_within = Duration::from_millis(200);
        capturer.start().await.unwrap();

        let asked = Instant::now();
        let error = capturer
            .stop_within(STREAM_STOP_ACK_LIMIT, release_within)
            .await
            .unwrap_err();
        let took = asked.elapsed();

        assert!(error.to_string().contains("release did not finish"));
        assert!(
            took >= STREAM_STOP_ACK_LIMIT + release_within,
            "stop took {took:?}"
        );
        assert!(!probe.freed());
        assert!(gate_closed(&capturer));
        assert_eq!(log.count(stop_stall::UNACKNOWLEDGED), 1);
        assert_eq!(log.count("releasing the stream did not finish"), 1);
        drop(hold);
    }

    /// The release thread is not the runtime's: a free that never returns
    /// leaves one parked thread and does not hold up shutdown.
    #[test]
    fn a_stuck_release_does_not_hold_up_runtime_shutdown() {
        let (hold, held) = std::sync::mpsc::channel();
        let (capturer, probe) = test_capturer(never_acknowledged(), Some(held));
        let limit = Duration::from_millis(50);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            capturer.start().await.unwrap();
            assert!(capturer.stop_within(limit, limit).await.is_err());
        });

        let shutdown = Instant::now();
        drop(runtime);

        assert!(shutdown.elapsed() < STALLED_RUNNER);
        assert!(!probe.freed());
        drop(hold);
    }
}
