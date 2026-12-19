use super::frame_accounting::{CaptureGapCounter, FrameLossCarry, ScreenFrameAccounting};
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
mod restart;

// An unprotected take restarts an interrupted stream as main does; the
// protected take's policy is in `restart`.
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
    let queue_depth = capture_queue_depth(config.fps as f32);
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

pub(crate) fn create_pixel_buffer_pool(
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

/// Set in a capture helper process: its stream keeps ScreenCaptureKit's
/// deepest queue, so a standby holding `standby::RING_MIN` capture buffers
/// (older kept frames are copies) still has buffers for new ones.
static CAPTURE_HELPER_PROCESS: AtomicBool = AtomicBool::new(false);
const HELPER_QUEUE_DEPTH: isize = 8;

pub(crate) fn capture_queue_depth(fps: f32) -> isize {
    if CAPTURE_HELPER_PROCESS.load(atomic::Ordering::Relaxed) {
        return HELPER_QUEUE_DEPTH.max(crate::standby::RING_MIN as isize + 2);
    }
    ((fps / 30.0 * 5.0).ceil() as isize).clamp(3, get_max_queue_depth())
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
        // A protected take starts on this stream, as an unprotected take does,
        // and the capture helpers take the video over once it records.
        let protected = if self.protected {
            self.helper_plan(
                &video_tx,
                &video_frame_counter,
                &drop_counter,
                &stall_health_tx,
                captures_window,
            )
        } else {
            None
        };
        let video_gate = protected.as_ref().map(|plan| plan.gate.clone());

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
            video_gate: video_gate.clone(),
        });

        let builder = scap_screencapturekit::Capturer::builder(content_filter, settings)
            .with_screen_status_samples()
            .with_output_sample_buf_cb({
                let video_frame_count = video_frame_counter.clone();
                let drop_counter = drop_counter.clone();
                let sys_audio_drop_counter = system_audio_drop_counter.clone();
                let sys_audio_frame_counter = system_audio_frame_counter.clone();
                let stall_health_tx = stall_health_tx.clone();
                let mut loss =
                    CaptureLossTracker::new(self.config.fps, display, frame_accounting.clone());
                let video_gate = video_gate.clone();
                move |frame| {
                    let sample_buffer = frame.sample_buf();

                    let mach_timestamp =
                        cm::Clock::convert_host_time_to_sys_units(sample_buffer.pts());
                    let timestamp = Timestamp::MachAbsoluteTime(
                        cap_timestamp::MachAbsoluteTimestamp::new(mach_timestamp),
                    );

                    match &frame {
                        scap_screencapturekit::Frame::ScreenStatus(frame) if !helpers_live(&video_gate) => {
                            loss.status(frame);
                        }
                        scap_screencapturekit::Frame::Screen(frame) if !helpers_live(&video_gate) => {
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

                            cap_fail::fail_ret!("screen_capture video frame skip");

                            video_frame_count.fetch_add(1, atomic::Ordering::Relaxed);

                            let Some(outcome) = send_screen_frame(
                                video_gate.as_deref(),
                                sample_buffer,
                                &video_tx,
                                VideoFrame {
                                    sample_buf: final_sample_buf,
                                    timestamp,
                                    capture: Some(receipt),
                                },
                                &stall_health_tx,
                            ) else {
                                return;
                            };
                            match outcome {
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
        let capturer = Capturer::new(Arc::new(builder.build()?), self.config.crop_bounds);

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
                protected,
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

/// This process's stream once the capture helpers have the video: kept for
/// system audio and for the target's health, at a token size and rate.
const TOKEN_STREAM_SIZE: u32 = 64;

fn token_stream(config: &Config, video_info: &VideoInfo) -> (Config, VideoInfo) {
    let mut token = config.clone();
    token.fps = 1;
    token.show_cursor = false;
    token.crop_bounds = None;
    (
        token,
        VideoInfo::from_raw_ffmpeg(
            video_info.pixel_format,
            TOKEN_STREAM_SIZE,
            TOKEN_STREAM_SIZE,
            1,
        ),
    )
}

fn token_settings(params: &CapturerRebuildParams, captures_window: bool) -> arc::R<sc::StreamCfg> {
    let (config, info) = token_stream(&params.config, &params.video_info);
    stream_settings(&config, &info, params.system_audio, captures_window, None)
}

/// Whether the capture helpers have taken the video from this process's
/// stream. Its video frames go nowhere after that.
fn helpers_live(gate: &Option<Arc<crate::standby_macos::VideoGate>>) -> bool {
    gate.as_ref().is_some_and(|gate| gate.helpers_live())
}

/// Sends a frame from this process's stream. In a protected take it passes
/// the take's video gate; `None` means it was left out because the capture
/// helpers have the video now, or it was not newer than the last frame.
fn send_screen_frame(
    gate: Option<&crate::standby_macos::VideoGate>,
    sample: &cm::SampleBuf,
    video_tx: &flume::Sender<VideoFrame>,
    frame: VideoFrame,
    stall_health_tx: &output_pipeline::HealthSender,
) -> Option<output_pipeline::StallSendOutcome> {
    let send = move || {
        output_pipeline::send_with_stall_budget_flume(
            video_tx,
            frame,
            "screen-video",
            stall_health_tx,
        )
    };
    match gate {
        None => Some(send()),
        Some(gate) => gate.in_process(crate::standby_macos::timestamp_ns(sample)?, send),
    }
}

/// What a capture helper records: exactly what this process would.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct HelperSpec {
    display: DisplayId,
    crop: Option<[f64; 4]>,
    fps: u32,
    show_cursor: bool,
    window: Option<WindowId>,
    width: u32,
    height: u32,
    excluded_windows: Vec<WindowId>,
    hide_desktop_icons: bool,
}

impl HelperSpec {
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn fps(&self) -> u32 {
        self.fps
    }

    fn new(config: &ScreenCaptureConfig<CMSampleBufferCapture>) -> Self {
        Self {
            display: config.config.display.clone(),
            crop: config.config.crop_bounds.map(|bounds| {
                [
                    bounds.position().x(),
                    bounds.position().y(),
                    bounds.size().width(),
                    bounds.size().height(),
                ]
            }),
            fps: config.config.fps,
            show_cursor: config.config.show_cursor,
            window: config.config.window.clone(),
            width: config.video_info.width,
            height: config.video_info.height,
            excluded_windows: config.excluded_windows.clone(),
            hide_desktop_icons: config.hide_desktop_icons,
        }
    }
}

fn describe_stream_error(err: &ns::Error) -> String {
    if is_user_stop_error(err) {
        "user-stopped".to_string()
    } else if is_capture_source_gone_error(err) {
        "source-gone".to_string()
    } else if !scap_screencapturekit::has_permission() {
        "permission".to_string()
    } else {
        format!("stream: {err}")
    }
}

/// The capture helper's stream: the same ScreenCaptureKit setup as this
/// process uses, video only.
pub(crate) struct HelperStream {
    frames: flume::Receiver<VideoFrame>,
    errors: broadcast::Receiver<arc::R<ns::Error>>,
    capturer: Capturer,
    follow: CancellationToken,
    _keep: (CancellationToken, DropGuard),
}

impl HelperStream {
    pub(crate) async fn open(spec: HelperSpec) -> Result<Self, String> {
        CAPTURE_HELPER_PROCESS.store(true, atomic::Ordering::Relaxed);
        // Only a missing permission ends the take as a lost target; any other
        // failure (the capture service restarting, say) is retried.
        let mut content = sc::ShareableContent::current().await.map_err(|e| {
            if scap_screencapturekit::has_permission() {
                format!("open: {e}")
            } else {
                format!("permission: {e}")
            }
        })?;
        if content.displays().is_empty()
            && let Ok(process) = sc::ShareableContent::current_process().await
            && !process.displays().is_empty()
        {
            content = process;
        }
        let crop = spec.crop.map(|[x, y, width, height]| {
            CropBounds::new(
                scap_targets::bounds::LogicalPosition::new(x, y),
                scap_targets::bounds::LogicalSize::new(width, height),
            )
        });
        let config = ScreenCaptureConfig::<CMSampleBufferCapture> {
            config: Config {
                display: spec.display,
                crop_bounds: crop,
                fps: spec.fps,
                show_cursor: spec.show_cursor,
                window: spec.window,
            },
            video_info: VideoInfo::from_raw_ffmpeg(
                CMSampleBufferCapture::pixel_format(),
                spec.width,
                spec.height,
                spec.fps,
            ),
            start_time: std::time::SystemTime::now(),
            system_audio: false,
            _phantom: std::marker::PhantomData,
            shareable_content: content,
            excluded_windows: spec.excluded_windows,
            hide_desktop_icons: spec.hide_desktop_icons,
            leave_out_hidden_sinks: false,
            protected: false,
        };
        let (video, _) = config.to_sources().await.map_err(|e| {
            if scap_screencapturekit::has_permission() {
                format!("open: {e:#}")
            } else {
                format!("permission: {e:#}")
            }
        })?;
        let VideoSourceConfig {
            inner,
            capturer,
            error_rx,
            cancel_token,
            drop_guard,
            rebuild_params,
            ..
        } = video;
        let follow = CancellationToken::new();
        if let Some(window) = capturable_window(
            &rebuild_params.config,
            &rebuild_params.excluded_windows,
            "follow",
        )
        .cloned()
        {
            tokio::spawn(follow_window_size(
                window,
                rebuild_params.clone(),
                Arc::new(Mutex::new(None)),
                capturer.clone(),
                follow.clone(),
            ));
        }
        Ok(Self {
            frames: inner.into_receiver(),
            errors: error_rx,
            capturer,
            follow,
            _keep: (cancel_token, drop_guard),
        })
    }

    pub(crate) async fn start(&self) -> Result<(), String> {
        self.capturer.start_classified().await.map_err(|e| {
            if scap_screencapturekit::has_permission() {
                format!("start: {e:#}")
            } else {
                format!("permission: {e:#}")
            }
        })
    }

    pub(crate) async fn stop(&self) {
        self.follow.cancel();
        let _ = self.capturer.stop().await;
    }

    pub(crate) async fn next_frame(&self) -> Option<arc::R<cm::SampleBuf>> {
        self.frames
            .recv_async()
            .await
            .ok()
            .map(|frame| frame.sample_buf)
    }

    /// The stream's errors, watched apart from its frames.
    pub(crate) fn take_errors(&mut self) -> HelperStreamErrors {
        HelperStreamErrors(self.errors.resubscribe())
    }
}

pub(crate) struct HelperStreamErrors(broadcast::Receiver<arc::R<ns::Error>>);

impl HelperStreamErrors {
    pub(crate) async fn next(&mut self) -> String {
        loop {
            match self.0.recv().await {
                Ok(err) => return describe_stream_error(err.as_ref()),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            }
        }
    }
}

impl ScreenCaptureConfig<CMSampleBufferCapture> {
    /// How a protected take's capture helpers start once it records. `None`
    /// keeps capture in this process, with a warning, as it was before.
    fn helper_plan(
        &self,
        video_tx: &flume::Sender<VideoFrame>,
        frames: &Arc<AtomicU32>,
        drops: &Arc<AtomicU64>,
        stall_health_tx: &output_pipeline::HealthSender,
        captures_window: bool,
    ) -> Option<HelperPlan> {
        let spec = match serde_json::to_string(&HelperSpec::new(self)) {
            Ok(spec) => spec,
            Err(error) => {
                warn!(%error, "Protected capture: could not describe the target; capturing in this process");
                return None;
            }
        };
        let Some(launch) = crate::standby_macos::launch(spec) else {
            warn!("Protected capture: no helper binary; capturing in this process");
            return None;
        };
        let deliver: crate::standby_macos::Deliver = Arc::new({
            let video_tx = video_tx.clone();
            let frames = frames.clone();
            let drops = drops.clone();
            let stall_health_tx = stall_health_tx.clone();
            move |sample_buf: arc::R<cm::SampleBuf>, _| {
                let ticks = cm::Clock::convert_host_time_to_sys_units(sample_buf.pts());
                frames.fetch_add(1, atomic::Ordering::Relaxed);
                let frame = VideoFrame {
                    sample_buf,
                    timestamp: Timestamp::MachAbsoluteTime(
                        cap_timestamp::MachAbsoluteTimestamp::new(ticks),
                    ),
                    capture: None,
                };
                match output_pipeline::send_with_stall_budget_flume(
                    &video_tx,
                    frame,
                    "screen-video",
                    &stall_health_tx,
                ) {
                    output_pipeline::StallSendOutcome::Sent => {}
                    _ => {
                        drops.fetch_add(1, atomic::Ordering::Relaxed);
                    }
                }
            }
        });
        Some(HelperPlan {
            launch,
            deliver,
            gate: Default::default(),
            captures_window,
        })
    }
}

/// A protected take's capture helpers, before they start.
struct HelperPlan {
    launch: crate::standby_macos::Launch,
    deliver: crate::standby_macos::Deliver,
    gate: Arc<crate::standby_macos::VideoGate>,
    captures_window: bool,
}

/// The running helpers, kept apart from `VideoSource` because they start
/// after the take does. Once closed, helpers that come up are stopped.
#[derive(Default)]
struct HelperSlot {
    pair: Option<crate::standby_macos::HelperPair>,
    closed: bool,
}

fn slot_closed(slot: &Mutex<HelperSlot>) -> bool {
    slot.lock().map_or(true, |slot| slot.closed)
}

/// From the take's start, waits this long at most for the helpers to take
/// over before this process's stream stays full-size for good. The first
/// helper normally sends 0.2 to 0.4 s after the take starts.
const HANDOVER_WAIT: Duration = Duration::from_secs(10);
/// The first helper starts capture only after this process's stream has a
/// frame: ScreenCaptureKit stalls a stream started within about 100 ms of
/// another one of the app's (see `standby_macos::pair`).
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);

// Public

pub struct StartCapturing;

// External

pub struct NewFrame(pub scap_screencapturekit::Frame);

// Internal

pub struct CaptureError(pub arc::R<ns::Error>);

struct Capturer {
    started: Arc<AtomicBool>,
    capturer: Arc<scap_screencapturekit::Capturer>,
    /// The size of the source rect this stream reads now. A restart builds
    /// a new stream for the window's size at that moment, so this is kept
    /// per stream rather than per recording.
    source_size: Arc<Mutex<Option<LogicalSize>>>,
}

impl Clone for Capturer {
    fn clone(&self) -> Self {
        Self {
            started: self.started.clone(),
            capturer: self.capturer.clone(),
            source_size: self.source_size.clone(),
            // error_rx: self.error_rx.resubscribe(),
        }
    }
}

impl Capturer {
    fn new(
        capturer: Arc<scap_screencapturekit::Capturer>,
        crop_bounds: Option<super::CropBounds>,
    ) -> Self {
        Self {
            started: Arc::new(AtomicBool::new(false)),
            capturer,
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
        self.start_with(|err| anyhow!(format!("{err}"))).await
    }

    /// Protected takes only: an interrupted capture service is a temporary
    /// failure their restart policy retries.
    async fn start_classified(&self) -> anyhow::Result<()> {
        self.start_with(restart::stream_error).await
    }

    async fn start_with(
        &self,
        map_err: impl FnOnce(arc::R<ns::Error>) -> anyhow::Error,
    ) -> anyhow::Result<()> {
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
            self.capturer.start().await.map_err(map_err)?;
        }

        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        if self
            .started
            .compare_exchange(
                true,
                false,
                atomic::Ordering::Relaxed,
                atomic::Ordering::Relaxed,
            )
            .is_ok()
        {
            self.capturer.stop().await.context("capturer_stop")?;
        }

        Ok(())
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
    protected: Option<HelperPlan>,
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
    protected: Option<Protected>,
}

/// A protected take's capture helpers: started once the take records,
/// stopped before anything else at Stop.
struct Protected {
    plan: Option<HelperPlan>,
    gate: Arc<crate::standby_macos::VideoGate>,
    slot: Arc<Mutex<HelperSlot>>,
    events: Option<
        tokio::sync::oneshot::Sender<
            tokio::sync::mpsc::UnboundedReceiver<crate::standby_macos::PairEvent>,
        >,
    >,
    params: Arc<CapturerRebuildParams>,
    /// Ends this process's window follow once the helpers have the video.
    follow: CancellationToken,
}

impl Protected {
    /// Starts the helpers next to the running take. The first helper starts
    /// once this process's stream has a frame and takes over with its first
    /// newer frame; then this stream drops to the token size it keeps for
    /// system audio. A take whose helpers never come up stays on this stream.
    fn start(&mut self, active_capturer: Arc<Mutex<Option<Capturer>>>, original: Capturer) {
        let Some(HelperPlan {
            launch,
            deliver,
            gate,
            captures_window,
        }) = self.plan.take()
        else {
            return;
        };
        let slot = self.slot.clone();
        let events = self.events.take();
        let params = self.params.clone();
        let follow = self.follow.clone();
        let start_ns = crate::standby_macos::host_now_ns();
        tokio::spawn(
            async move {
                let started = Instant::now();
                while gate.last().is_none() && started.elapsed() < FIRST_FRAME_WAIT {
                    if slot_closed(&slot) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let pair = tokio::task::spawn_blocking({
                    let gate = gate.clone();
                    move || crate::standby_macos::HelperPair::start(launch, deliver, gate, start_ns)
                })
                .await;
                let mut pair = match pair {
                    Ok(Ok(pair)) => pair,
                    Ok(Err(error)) => {
                        warn!(error = %format!("{error:#}"), "Protected capture: helpers unavailable; capturing in this process");
                        return;
                    }
                    Err(error) => {
                        warn!(%error, "Protected capture: helper startup task failed; capturing in this process");
                        return;
                    }
                };
                if let (Some(events), Some(receiver)) = (events, pair.take_events()) {
                    let _ = events.send(receiver);
                }
                let late = match slot.lock() {
                    Ok(mut slot) if !slot.closed => {
                        slot.pair = Some(pair);
                        None
                    }
                    _ => Some(pair),
                };
                if let Some(mut pair) = late {
                    let _ = tokio::task::spawn_blocking(move || pair.stop()).await;
                    return;
                }
                info!(
                    helper_ms = started.elapsed().as_millis() as u64,
                    "Protected capture: active helper sending"
                );
                while !gate.helpers_live() {
                    if slot_closed(&slot) {
                        return;
                    }
                    if started.elapsed() > HANDOVER_WAIT {
                        warn!("Protected capture: helpers did not take over; capturing in this process");
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                info!(
                    handover_ms = started.elapsed().as_millis() as u64,
                    "Protected capture: helpers have the video"
                );
                follow.cancel();
                let capturer = active_capturer
                    .lock()
                    .ok()
                    .and_then(|active| active.clone())
                    .unwrap_or(original);
                let update = capturer
                    .capturer
                    .update_cfg(&token_settings(&params, captures_window));
                match update.await {
                    Ok(()) => debug!("Protected capture: this process's stream is token-size"),
                    Err(error) => {
                        warn!(%error, "Protected capture: could not shrink this process's stream")
                    }
                }
            }
            .in_current_span(),
        );
    }

    /// Closes the video, then stops the helpers.
    async fn stop(&self) {
        self.gate.close();
        let pair = match self.slot.lock() {
            Ok(mut slot) => {
                slot.closed = true;
                slot.pair.take()
            }
            Err(_) => None,
        };
        if let Some(mut pair) = pair {
            let _ = tokio::task::spawn_blocking(move || pair.stop()).await;
        }
    }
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
            protected,
        } = config;

        let monitor_cancel = cancel_token.clone();
        let pipeline_cancel = ctx.stop_token();
        let stop_signal = ctx.stop_signal();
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

        let follow_cancel = cancel_token.child_token();
        let protected = protected.map(|plan| {
            let (events_tx, events_rx) = tokio::sync::oneshot::channel::<
                tokio::sync::mpsc::UnboundedReceiver<crate::standby_macos::PairEvent>,
            >();
            let health_tx = health_tx.clone();
            let stop_signal = stop_signal.clone();
            let pipeline_cancel = pipeline_cancel.clone();
            let events_cancel = cancel_token.clone();
            let gate = plan.gate.clone();
            let target = if rebuild_params.config.window.is_some() {
                "window"
            } else {
                "display"
            };
            ctx.tasks().spawn("capture-helper-events", async move {
                // The helpers hand their events over once they are up.
                let mut events = select! {
                    _ = events_cancel.cancelled() => return Ok(()),
                    events = events_rx => match events {
                        Ok(events) => events,
                        Err(_) => return Ok(()),
                    },
                };
                // The first event decides: target lost ends the take the
                // usual way, too many failures fail it.
                let event = select! {
                    _ = events_cancel.cancelled() => return Ok(()),
                    event = events.recv() => event,
                };
                match event {
                    None => Ok(()),
                    Some(crate::standby_macos::PairEvent::TargetLost(why)) => {
                        warn!(%why, "Protected capture: target lost; keeping what was recorded");
                        output_pipeline::emit_health(
                            &health_tx,
                            output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                target: target.to_string(),
                            },
                        );
                        stop_signal.mark_user_stopped();
                        pipeline_cancel.cancel();
                        Ok(())
                    }
                    Some(crate::standby_macos::PairEvent::Failed(why)) if !gate.helpers_live() => {
                        warn!(%why, "Protected capture: helpers failed before taking over; capturing in this process");
                        Ok(())
                    }
                    Some(crate::standby_macos::PairEvent::Failed(why)) => {
                        error!(%why, "Protected capture failed");
                        Err(anyhow!("Screen capture failed: {why}"))
                    }
                }
            });
            Protected {
                gate: plan.gate.clone(),
                plan: Some(plan),
                slot: Default::default(),
                events: Some(events_tx),
                params: rebuild_params.clone(),
                follow: follow_cancel.clone(),
            }
        });

        if let Some(window) = capturable_window(
            &rebuild_params.config,
            &rebuild_params.excluded_windows,
            "follow",
        )
        .cloned()
        {
            ctx.tasks().spawn(
                "screen-capture-window-follow",
                follow_window_size(
                    window,
                    rebuild_params.clone(),
                    active_capturer.clone(),
                    capturer.clone(),
                    follow_cancel,
                ),
            );
        }

        ctx.tasks().spawn("screen-capture-monitor", async move {
            let mut restart_budget = restart::RestartBudget::default();
            let mut restart_count = 0u32;
            let mut window_watch =
                window_to_watch(&rebuild_params.config, &rebuild_params.excluded_windows)
                    .map(|window| (window, tokio::time::interval(WINDOW_WATCH_INTERVAL), 0u32));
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

                        let protected = rebuild_params.video_gate.is_some();
                        let mark_stopped = || {
                            if let Ok(guard) = active_capturer.lock() {
                                guard.as_ref().unwrap_or(&original_capturer).mark_stopped();
                            } else {
                                original_capturer.mark_stopped();
                            }
                        };
                        // didStopWithError means the stream is already dead. In a protected
                        // take Stop must not wait for it to confirm cleanup while a
                        // replacement is being prepared. Unprotected takes mark it where
                        // main does.
                        if protected {
                            mark_stopped();
                        }
                        let user_stopped = is_user_stop_error(err.as_ref());
                        if user_stopped || is_capture_source_gone_error(err.as_ref()) {
                            if !protected {
                                mark_stopped();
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

                        if !protected && is_system_stop_error(err.as_ref()) {
                            if monitor_cancel.is_cancelled() {
                                break Ok(());
                            }

                            mark_stopped();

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

                        if protected && restart::interrupted(&err) {
                            output_pipeline::emit_health(
                                &health_tx,
                                output_pipeline::PipelineHealthEvent::SourceRestarting,
                            );
                            let writers = hidden_sink_watch
                                .as_ref()
                                .map(|watch| watch.exclusion.writers.clone())
                                .unwrap_or_default();
                            let replacement = restart_budget.reconnect(
                                &monitor_cancel,
                                &pipeline_cancel,
                                || start_replacement(
                                    &rebuild_params,
                                    &writers,
                                    &error_rx,
                                    &monitor_cancel,
                                    &pipeline_cancel,
                                ),
                            ).await;
                            let (stream, exclusion) = match replacement {
                                Ok(Some(pair)) => pair,
                                Ok(None) if monitor_cancel.is_cancelled() || pipeline_cancel.is_cancelled() => break Ok(()),
                                Ok(None) => continue,
                                Err(error) => {
                                    if matches!(
                                        error.downcast_ref::<restart::TemporaryFailure>(),
                                        Some(restart::TemporaryFailure::DisplayUnavailable)
                                    ) {
                                        output_pipeline::emit_health(
                                            &health_tx,
                                            output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                                target: "display".to_string(),
                                            },
                                        );
                                    }
                                    return Err(error.context("Screen capture restart failed"));
                                }
                            };
                            if let Err(late) = restart::install(
                                &active_capturer,
                                stream,
                                &monitor_cancel,
                                &pipeline_cancel,
                            ) {
                                tokio::time::timeout(Duration::from_secs(5), late.stop())
                                    .await.context("Timed out stopping interrupted capture")??;
                                if !monitor_cancel.is_cancelled() && !pipeline_cancel.is_cancelled() {
                                    return Err(anyhow!("Unable to register replacement screen capture"));
                                }
                                break Ok(());
                            }
                            hidden_sink_watch = exclusion.watch();
                            output_pipeline::emit_health(
                                &health_tx,
                                output_pipeline::PipelineHealthEvent::SourceRestarted,
                            );
                            continue;
                        }

                        if !protected {
                            // didStopWithError means the stream has already stopped, so Stop must
                            // not wait on it, or it can never confirm cleanup.
                            mark_stopped();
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
                protected,
            })
    }

    fn start(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
        async move {
            self.capturer.start().await?;
            if let Some(protected) = &mut self.protected {
                protected.start(self.active_capturer.clone(), self.capturer.clone());
            }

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

            // Close the video and stop the helpers first: nothing captured
            // after Stop reaches the pipeline.
            if let Some(protected) = self.protected.take() {
                protected.stop().await;
            }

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

/// Keeps a window capture's source rect on the window as it is resized.
async fn follow_window_size(
    window: WindowId,
    params: Arc<CapturerRebuildParams>,
    active_capturer: Arc<Mutex<Option<Capturer>>>,
    original_capturer: Capturer,
    follow_cancel: CancellationToken,
) -> anyhow::Result<()> {
    let mut display_scale: Option<f64> = None;
    let mut last_change: Option<Instant> = None;
    loop {
        let interval = if last_change.is_some_and(|at| at.elapsed() < WINDOW_FOLLOW_ACTIVE_FOR) {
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
        let update = capturer.capturer.update_cfg(&stream_settings(
            &params.config,
            &params.video_info,
            params.system_audio,
            true,
            Some(crop),
        ));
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
}

fn is_system_stop_error(err: &ns::Error) -> bool {
    err.code() == sc::error::code::SYSTEM_STOPPED_STREAM as ns::Integer
        && err.domain().to_string() == sc::error::domain().to_string()
}

fn system_stop_message() -> &'static str {
    "Screen capture stopped because macOS made the display unavailable. This commonly happens when the lid is closed or the display sleeps."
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
    /// Set in a protected take; see `VideoGate`.
    video_gate: Option<Arc<crate::standby_macos::VideoGate>>,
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
    let update = capturer.capturer.update_content_filter(&fallback.0);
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
        (exclusion, capturer.capturer.update_content_filter(&filter))
    };
    update
        .await
        .map_err(|e| anyhow!("Failed to update content filter: {e}"))?;
    Ok(exclusion)
}

async fn start_replacement(
    params: &CapturerRebuildParams,
    writers: &[sys::Pid],
    errors: &broadcast::Receiver<arc::R<ns::Error>>,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) -> anyhow::Result<Option<(Capturer, HiddenSinkExclusion)>> {
    if !errors.is_empty() {
        return Ok(None);
    }
    if !scap_screencapturekit::has_permission() {
        return Err(anyhow!(
            "Screen recording permission is no longer available"
        ));
    }
    let (stream, exclusion) = rebuild_capturer(params, writers.to_vec()).await?;
    if cancel.is_cancelled() || stop.is_cancelled() || !errors.is_empty() {
        return Ok(None);
    }
    stream.start_classified().await?;
    Ok(Some((stream, exclusion)))
}

/// `writers` are the apps already left out of System Audio; they stay left out.
async fn rebuild_capturer(
    params: &CapturerRebuildParams,
    mut writers: Vec<sys::Pid>,
) -> anyhow::Result<(Capturer, HiddenSinkExclusion)> {
    // Unprotected takes keep main's errors and start the stream here; a
    // protected take classifies errors and starts the stream itself.
    let protected = params.video_gate.is_some();
    let shareable_content = match sc::ShareableContent::current().await {
        Ok(content) => content,
        Err(e) if protected => {
            return Err(
                restart::stream_error(e).context("Failed to get shareable content during restart")
            );
        }
        Err(e) => {
            return Err(anyhow!(
                "Failed to get shareable content during restart: {e}"
            ));
        }
    };

    let display = match Display::from_id(&params.display_id) {
        Some(display) => display,
        None if protected => return Err(restart::TemporaryFailure::DisplayUnavailable.into()),
        None => {
            return Err(anyhow!(
                "Display not found during restart: {:?}",
                params.display_id
            ));
        }
    };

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

    let settings = if helpers_live(&params.video_gate) {
        token_settings(params, captures_window)
    } else {
        stream_settings(
            &params.config,
            &params.video_info,
            params.system_audio,
            captures_window,
            crop_bounds,
        )
    };

    let expected_width = params.video_info.width as usize;
    let expected_height = params.video_info.height as usize;

    let video_tx = params.video_tx.clone();
    let mut audio_tx = params.audio_tx.clone();
    let error_tx = params.error_tx.clone();

    let builder = scap_screencapturekit::Capturer::builder(content_filter, settings)
        .with_screen_status_samples()
        .with_output_sample_buf_cb({
            let video_frame_count = params.video_frame_counter.clone();
            let drop_counter = params.drop_counter.clone();
            let frame_scaler = params.frame_scaler.clone();
            let scaling_logged = params.scaling_logged.clone();
            let scaled_frame_count = params.scaled_frame_count.clone();
            let sys_audio_drop_counter = params.system_audio_drop_counter.clone();
            let sys_audio_frame_counter = params.system_audio_frame_counter.clone();
            let stall_health_tx = params.stall_health_tx.clone();
            let mut loss =
                CaptureLossTracker::new(params.config.fps, display, params.frame_accounting.clone());
            let video_gate = params.video_gate.clone();
            move |frame| {
                let sample_buffer = frame.sample_buf();

                let mach_timestamp =
                    cm::Clock::convert_host_time_to_sys_units(sample_buffer.pts());
                let timestamp = Timestamp::MachAbsoluteTime(
                    cap_timestamp::MachAbsoluteTimestamp::new(mach_timestamp),
                );

                match &frame {
                    scap_screencapturekit::Frame::ScreenStatus(frame) if !helpers_live(&video_gate) => {
                        loss.status(frame);
                    }
                    scap_screencapturekit::Frame::Screen(frame) if !helpers_live(&video_gate) => {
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

                        cap_fail::fail_ret!("screen_capture video frame skip");

                        video_frame_count.fetch_add(1, atomic::Ordering::Relaxed);

                        let Some(outcome) = send_screen_frame(
                            video_gate.as_deref(),
                            sample_buffer,
                            &video_tx,
                            VideoFrame {
                                sample_buf: final_sample_buf,
                                timestamp,
                                capture: Some(receipt),
                            },
                            &stall_health_tx,
                        ) else {
                            return;
                        };
                        match outcome {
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

    if protected {
        let capturer = Capturer::new(
            Arc::new(builder.build().map_err(restart::stream_error)?),
            crop_bounds,
        );
        return Ok((capturer, hidden_sink));
    }
    let capturer = Capturer::new(Arc::new(builder.build()?), crop_bounds);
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
            rebuild_params,
            standalone,
        ) = config;
        let protected = rebuild_params.video_gate.is_some();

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
                                    if !protected && is_system_stop_error(err.as_ref()) && standalone {
                                        capturer_for_monitor.mark_stopped();
                                        warn!("System audio stream stopped by the system; ending the audio-only recording");
                                        stop_signal.mark_user_stopped();
                                        pipeline_cancel.cancel();
                                        break;
                                    }
                                    if !protected && is_system_stop_error(err.as_ref()) {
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
                                    if protected
                                        && standalone
                                        && err.code() == sc::error::code::SYSTEM_STOPPED_STREAM
                                        && restart::interrupted(&err)
                                    {
                                        capturer_for_monitor.mark_stopped();
                                        warn!("System audio stream stopped by the system; ending the audio-only recording");
                                        stop_signal.mark_user_stopped();
                                        pipeline_cancel.cancel();
                                        break;
                                    }
                                    if protected && !standalone && restart::interrupted(&err) {
                                        // The video monitor owns the shared stream and its retry budget.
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
}
