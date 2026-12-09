use super::cadence::FrameCadenceGate;
use super::linux_dmabuf_import;
use super::linux_shm::{self, SharedMapping, ShmSegment};
use super::*;
use crate::feeds::microphone::{self, MicrophoneFeed, MicrophoneFeedLock};
use crate::ffmpeg::FFmpegVideoFrame;
use crate::output_pipeline::{
    self, AudioFrame, AudioSource, SetupCtx, StallSendOutcome, VideoSource as OutputVideoSource,
    send_with_stall_budget_futures,
};
use anyhow::{Context as _, anyhow, bail};
use ashpd::desktop::{
    PersistMode, Session,
    screencast::{CursorMode, Screencast, SourceType, Stream as PortalStream},
};
use cap_timestamp::Timestamp;
use futures::{Stream, StreamExt, channel::mpsc};
use kameo::{Actor as _, actor::ActorRef};
use pipewire as pw;
use pw::{properties::properties, spa};
use std::{
    os::fd::OwnedFd,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, EventMask, ImageFormat, ImageOrder, MapState,
};
use x11rb::rust_connection::RustConnection;

mod frame_scaler;
mod portal_grants;

#[cfg(test)]
mod x11_tests;

#[cfg(test)]
mod system_audio_channel_tests;

#[cfg(test)]
mod audio_only_null_sink_tests;

#[cfg(test)]
mod wayland_portal_tests;

use frame_scaler::FrameScaler;

#[derive(Debug)]
pub struct X11Capture;

impl ScreenCaptureFormat for X11Capture {
    type VideoFormat = ffmpeg::frame::Video;

    fn pixel_format() -> ffmpeg::format::Pixel {
        ffmpeg::format::Pixel::BGRZ
    }

    fn audio_info() -> AudioInfo {
        AudioInfo::new(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed),
            48_000,
            2,
        )
        .expect("static F32/48kHz/stereo audio config")
    }
}

pub struct VideoSourceConfig {
    video_info: VideoInfo,
    input: LinuxInputConfig,
}

impl VideoSourceConfig {
    pub(crate) fn video_info(&self) -> VideoInfo {
        self.video_info
    }
}

enum LinuxInputConfig {
    X11(X11InputConfig),
    Wayland(WaylandInputConfig),
}

#[doc(hidden)]
pub struct X11InputConfig {
    pub display_name: String,
    pub window_id: Option<u32>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub show_cursor: bool,
}

struct WaylandInputConfig {
    frames: WaylandFrames,
    portal_session: WaylandPortalSession,
}

enum WaylandFrames {
    Own(PipewireNodeInput),
    /// The Studio recording's one stream, kept connected through pauses.
    Kept(KeptCapture),
}

/// Closes when the last clone drops.
#[derive(Clone)]
struct WaylandPortalSession {
    session: Arc<Session<'static, Screencast<'static>>>,
    _close_on_drop: Arc<tokio::sync::oneshot::Sender<()>>,
}

impl WaylandPortalSession {
    fn new(session: Session<'static, Screencast<'static>>) -> Self {
        let session = Arc::new(session);
        let (close_on_drop, dropped) = tokio::sync::oneshot::channel::<()>();
        let close = {
            let session = session.clone();
            async move {
                let _ = dropped.await;
                let result = tokio::time::timeout(Duration::from_secs(3), session.close())
                    .await
                    .context("Wayland screen capture portal session close timed out")?;
                if let Err(ashpd::Error::Portal(ashpd::PortalError::ZBus(
                    ashpd::zbus::Error::MethodError(name, _, _),
                ))) = &result
                    && matches!(
                        name.as_str(),
                        "org.freedesktop.DBus.Error.UnknownObject"
                            | "org.freedesktop.DBus.Error.UnknownMethod"
                    )
                {
                    return Ok(());
                }
                result.context("close Wayland screen capture portal session")
            }
        };
        if let Some(scope) = crate::output_pipeline::PipelineBuildScope::current() {
            scope.spawn_cleanup(close);
        } else {
            drop(tokio::spawn(async move {
                if let Err(error) = close.await {
                    tracing::warn!(%error, "Could not close the Wayland screen capture portal session");
                }
            }));
        }
        Self {
            session,
            _close_on_drop: Arc::new(close_on_drop),
        }
    }
}

tokio::task_local! {
    static SEGMENT_PORTAL: (WaylandPortalReuse, bool);
}

/// The screen-cast session a Studio recording keeps from its first segment, so
/// resuming reads the same shared screen or window instead of asking again.
#[derive(Clone, Default)]
pub struct WaylandPortalReuse(Arc<parking_lot::Mutex<Option<KeptWayland>>>);

#[derive(Clone)]
struct KeptWayland {
    session: WaylandPortalSession,
    stream: PortalStream,
    capture: Option<KeptCapture>,
    /// The recording's lifetime scope, where the first segment opened the
    /// session. Every kept capture's thread joins with it, never with a resume's
    /// scope, so a discarded resume never waits on the stream it started.
    root: Option<crate::output_pipeline::PipelineBuildScope>,
}

pub(crate) const WAYLAND_SHARING_ENDED: &str =
    "Screen sharing ended while the recording was paused, so it cannot resume";
pub(crate) const WAYLAND_SCREEN_CHANGED: &str =
    "The recorded screen changed while the recording was paused, so it cannot resume";

impl WaylandPortalReuse {
    pub async fn scope<F: std::future::Future>(&self, first_segment: bool, future: F) -> F::Output {
        SEGMENT_PORTAL
            .scope((self.clone(), first_segment), future)
            .await
    }

    pub fn release(&self) {
        drop(self.0.lock().take());
    }

    /// The kept stream's capture, started by the first segment. A resumed
    /// segment attaches to it instead of connecting a new stream, so the
    /// compositor never re-enables the stream (GNOME paces a re-enabled
    /// stream slower).
    fn capture(
        &self,
        video_info: VideoInfo,
        node: PipewireNodeInput,
        session: &WaylandPortalSession,
    ) -> anyhow::Result<KeptCapture> {
        let mut slot = self.0.lock();
        let kept = slot
            .as_mut()
            .ok_or_else(|| anyhow!(WAYLAND_SHARING_ENDED))?;
        if let Some(capture) = &kept.capture {
            if capture.ended() {
                bail!(WAYLAND_SHARING_ENDED);
            }
            let kept_info = capture.0.video_info;
            if (kept_info.width, kept_info.height, kept_info.pixel_format)
                == (video_info.width, video_info.height, video_info.pixel_format)
            {
                return Ok(capture.clone());
            }
            // The screen's size or scale changed while paused: this resume
            // reads the session through a new stream at the new size.
            tracing::info!(
                from = ?(kept_info.width, kept_info.height),
                to = ?(video_info.width, video_info.height),
                "the recorded screen changed size while paused; a new stream reads the kept session"
            );
        }
        let capture = KeptCapture::start(video_info, node, session.clone(), kept.root.as_ref())?;
        kept.capture = Some(capture.clone());
        Ok(capture)
    }
}

/// One PipeWire stream a Studio recording keeps from its first segment to
/// Stop. A recording segment attaches to it; while paused nothing is attached
/// and the stream is inactive. The capture stops when the last clone drops.
#[derive(Clone)]
struct KeptCapture(Arc<KeptCaptureInner>);

struct KeptCaptureInner {
    frames: Arc<KeptFrames>,
    stop: CancellationToken,
    video_info: VideoInfo,
}

impl Drop for KeptCaptureInner {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Default)]
struct KeptFrames {
    sink: parking_lot::Mutex<Option<FrameSink>>,
    /// The newest frame before the first segment attaches, sent first on
    /// attach. Lock after `sink`.
    latest: parking_lot::Mutex<Option<ffmpeg::frame::Video>>,
    ended: parking_lot::Mutex<Option<String>>,
    /// Set while no segment is attached and the stream is inactive, so the
    /// compositor stops producing frames for it during a pause.
    inactive: AtomicBool,
    /// When the stream was made active again, until its first frame is sent.
    reactivated_at: parking_lot::Mutex<Option<Instant>>,
    /// The last frame before the pause. Sent, stamped at reactivation, only if
    /// the compositor sends nothing soon after: some send only on damage, and
    /// a segment without a frame is left out with its audio. Lock after `sink`.
    fallback: parking_lot::Mutex<Option<ffmpeg::frame::Video>>,
}

struct FrameSink {
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    health_tx: output_pipeline::HealthSender,
}

impl KeptCapture {
    /// `keep_alive` (the portal session) lives as long as the stream.
    fn start(
        video_info: VideoInfo,
        node: PipewireNodeInput,
        keep_alive: impl Send + 'static,
        root: Option<&crate::output_pipeline::PipelineBuildScope>,
    ) -> anyhow::Result<Self> {
        let frames = Arc::new(KeptFrames::default());
        let stop = CancellationToken::new();
        // The recording's lifetime join waits for this thread.
        let completion = root.map(|scope| scope.task_completion());
        std::thread::Builder::new()
            .name("wayland-kept-capture".into())
            .spawn({
                let frames = frames.clone();
                let stop = stop.clone();
                move || {
                    let _completion = completion;
                    let result = capture_pipewire_node(
                        video_info,
                        node,
                        FrameTarget::Kept(frames.clone()),
                        stop,
                    );
                    drop(keep_alive);
                    let ended = match result {
                        Ok(()) => "The screen capture stopped".to_string(),
                        Err(error) => format!("{error:#}"),
                    };
                    frames.ended.lock().get_or_insert(ended);
                }
            })
            .context("start the Wayland screen capture thread")?;
        Ok(Self(Arc::new(KeptCaptureInner {
            frames,
            stop,
            video_info,
        })))
    }

    fn ended(&self) -> bool {
        self.0.frames.ended.lock().is_some()
    }
}

/// A recording segment's share of the kept stream: attached until the segment
/// stops, so frames reach it only while it records.
fn follow_kept_capture(
    capture: KeptCapture,
    mut video_tx: mpsc::Sender<FFmpegVideoFrame>,
    health_tx: output_pipeline::HealthSender,
    stop_token: CancellationToken,
) -> anyhow::Result<()> {
    let frames = &capture.0.frames;
    if frames.ended.lock().is_some() {
        bail!(WAYLAND_SHARING_ENDED);
    }
    {
        // One critical section, so no frame falls between the newest one and
        // the attach.
        let mut sink = frames.sink.lock();
        if let Some(frame) = frames.latest.lock().as_ref().and_then(share_frame) {
            let _ = video_tx.try_send(FFmpegVideoFrame {
                inner: frame,
                timestamp: Timestamp::Instant(Instant::now()),
            });
        }
        *sink = Some(FrameSink {
            video_tx,
            health_tx,
        });
    }
    let result = loop {
        if stop_token.is_cancelled() {
            break Ok(());
        }
        if let Some(error) = frames.ended.lock().clone() {
            break Err(anyhow!(error));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    *frames.sink.lock() = None;
    result
}

/// Where a capture's frames go.
enum FrameTarget {
    Fixed {
        video_tx: mpsc::Sender<FFmpegVideoFrame>,
        health_tx: output_pipeline::HealthSender,
    },
    Kept(Arc<KeptFrames>),
}

/// A second reference to a frame's pixels, not a copy. Captured frames are
/// never written after capture, so the kept stream can hold its newest frame
/// while the same frame goes on to a segment.
fn share_frame(frame: &ffmpeg::frame::Video) -> Option<ffmpeg::frame::Video> {
    let shared = unsafe { ffmpeg::ffi::av_frame_clone(frame.as_ptr()) };
    (!shared.is_null()).then(|| unsafe { ffmpeg::frame::Video::wrap(shared) })
}

/// Also returns whether the capture reads a kept session. A segment after the
/// first never opens a session, so it can never bring up the share dialog.
async fn wayland_portal_for_segment(
    source: &LinuxCaptureSource,
    show_cursor: bool,
    display: Option<&DisplayId>,
) -> anyhow::Result<(WaylandPortalCapture, bool)> {
    let segment = SEGMENT_PORTAL.try_with(Clone::clone).ok();
    let kept = segment.as_ref().and_then(|(reuse, _)| {
        reuse
            .0
            .lock()
            .as_ref()
            .map(|kept| (kept.session.clone(), kept.stream.clone()))
    });
    if let Some((portal_session, stream)) = kept {
        let proxy: Screencast<'static> = Screencast::new()
            .await
            .context("connect to XDG Desktop Portal ScreenCast")?;
        // Also a liveness check: the portal ends a session the person stops
        // sharing, then refuses it. The remote is used only when the screen's
        // size changed and a new stream replaces the kept one.
        let fd = proxy
            .open_pipe_wire_remote(&portal_session.session)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "the kept Wayland screen-cast session refused a new PipeWire remote");
                anyhow!(WAYLAND_SHARING_ENDED)
            })?;
        tracing::info!(
            node_id = stream.pipe_wire_node_id(),
            "segment reads the kept Wayland screen-cast session"
        );
        let capture = WaylandPortalCapture {
            stream,
            fd,
            portal_session,
        };
        return Ok((capture, true));
    }
    if let Some((_, false)) = &segment {
        bail!(WAYLAND_SHARING_ENDED);
    }
    let portal = open_wayland_portal(source, show_cursor, display).await?;
    if let Some((reuse, true)) = &segment {
        reuse.0.lock().get_or_insert_with(|| KeptWayland {
            session: portal.portal_session.clone(),
            stream: portal.stream.clone(),
            capture: None,
            root: crate::output_pipeline::PipelineBuildScope::current(),
        });
    }
    Ok((portal, false))
}

pub struct VideoSource {
    info: VideoInfo,
    stop_token: CancellationToken,
}

impl ScreenCaptureConfig<X11Capture> {
    pub async fn to_sources(
        &self,
    ) -> anyhow::Result<(VideoSourceConfig, Option<SystemAudioSourceConfig>)> {
        let source = if prefers_wayland_portal() {
            let (video_info, input) = create_wayland_source_config(self).await?;
            VideoSourceConfig {
                video_info,
                input: LinuxInputConfig::Wayland(input),
            }
        } else {
            let display = Display::from_id(&self.config.display)
                .ok_or_else(|| anyhow!("Display not found"))?;
            let display_position = display
                .raw_handle()
                .physical_position()
                .ok_or_else(|| anyhow!("Display position unavailable"))?;
            let display_size = display
                .physical_size()
                .ok_or_else(|| anyhow!("Display size unavailable"))?;

            let crop = self.config.crop_bounds.map(|crop| {
                (
                    crop.position().x(),
                    crop.position().y(),
                    crop.size().width(),
                    crop.size().height(),
                )
            });
            let (x, y, width, height) = x11_capture_rect(
                display_position.x(),
                display_position.y(),
                display_size.width(),
                display_size.height(),
                crop,
            )?;
            let video_info =
                if matches!(&self.config.linux_source, LinuxCaptureSource::Window { .. }) {
                    self.video_info
                } else {
                    let output_size = constrain_capture_size(
                        PhysicalSize::new(f64::from(width), f64::from(height)),
                        Some((self.video_info.width, self.video_info.height)),
                    );
                    VideoInfo {
                        width: output_size.width() as u32,
                        height: output_size.height() as u32,
                        ..self.video_info
                    }
                };

            VideoSourceConfig {
                video_info,
                input: LinuxInputConfig::X11(X11InputConfig {
                    display_name: std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string()),
                    window_id: match &self.config.linux_source {
                        LinuxCaptureSource::Window { id } => {
                            Some(id.to_string().parse().context("Invalid X11 window ID")?)
                        }
                        LinuxCaptureSource::Display | LinuxCaptureSource::Area => None,
                    },
                    x,
                    y,
                    width,
                    height,
                    fps: self.config.fps,
                    show_cursor: self.config.show_cursor,
                }),
            }
        };
        let system_audio = if self.system_audio {
            Some(create_system_audio_source_config().await?)
        } else {
            None
        };

        Ok((source, system_audio))
    }
}

pub fn x11_capture_rect(
    display_x: f64,
    display_y: f64,
    display_width: f64,
    display_height: f64,
    crop: Option<(f64, f64, f64, f64)>,
) -> anyhow::Result<(i32, i32, u32, u32)> {
    let (x, y, width, height) =
        x11_capture_bounds(display_x, display_y, display_width, display_height, crop, 2)?;
    Ok((x, y, ensure_even(width), ensure_even(height)))
}

pub fn x11_screenshot_rect(
    display_x: f64,
    display_y: f64,
    display_width: f64,
    display_height: f64,
    crop: Option<(f64, f64, f64, f64)>,
) -> anyhow::Result<(i32, i32, u32, u32)> {
    x11_capture_bounds(display_x, display_y, display_width, display_height, crop, 1)
}

fn x11_capture_bounds(
    display_x: f64,
    display_y: f64,
    display_width: f64,
    display_height: f64,
    crop: Option<(f64, f64, f64, f64)>,
    minimum: i32,
) -> anyhow::Result<(i32, i32, u32, u32)> {
    let display_left = floor_i32(display_x, "display x")?;
    let display_top = floor_i32(display_y, "display y")?;
    let display_right = ceil_i32(
        display_x + display_width.max(f64::from(minimum)),
        "display right",
    )?;
    let display_bottom = ceil_i32(
        display_y + display_height.max(f64::from(minimum)),
        "display bottom",
    )?;

    if display_right - display_left < minimum || display_bottom - display_top < minimum {
        bail!("X11 display bounds are too small for capture");
    }

    let (raw_left, raw_top, raw_right, raw_bottom) = match crop {
        Some((x, y, width, height)) => (
            floor_i32(display_x + x, "capture x")?,
            floor_i32(display_y + y, "capture y")?,
            ceil_i32(
                display_x + x + width.max(f64::from(minimum)),
                "capture right",
            )?,
            ceil_i32(
                display_y + y + height.max(f64::from(minimum)),
                "capture bottom",
            )?,
        ),
        None => (display_left, display_top, display_right, display_bottom),
    };

    let left = raw_left.clamp(display_left, display_right - minimum);
    let top = raw_top.clamp(display_top, display_bottom - minimum);
    let right = raw_right.clamp(left + minimum, display_right);
    let bottom = raw_bottom.clamp(top + minimum, display_bottom);

    Ok((left, top, (right - left) as u32, (bottom - top) as u32))
}

fn floor_i32(value: f64, label: &str) -> anyhow::Result<i32> {
    finite_i32(value, label)
        .map(f64::floor)
        .map(|value| value as i32)
}

fn ceil_i32(value: f64, label: &str) -> anyhow::Result<i32> {
    finite_i32(value, label)
        .map(f64::ceil)
        .map(|value| value as i32)
}

fn finite_i32(value: f64, label: &str) -> anyhow::Result<f64> {
    if !value.is_finite() || value < i32::MIN as f64 || value > i32::MAX as f64 {
        bail!("Invalid X11 {label}: {value}");
    }
    Ok(value)
}

impl OutputVideoSource for VideoSource {
    type Config = VideoSourceConfig;
    type Frame = FFmpegVideoFrame;

    async fn setup(
        config: Self::Config,
        video_tx: mpsc::Sender<Self::Frame>,
        ctx: &mut SetupCtx,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let stop_token = ctx.stop_token();
        let health_tx = ctx.health_tx().clone();
        let info = config.video_info;
        match config.input {
            LinuxInputConfig::X11(input) => {
                ctx.tasks().spawn_thread("x11-capture-thread", {
                    let stop_token = stop_token.clone();
                    move || capture_x11(info, input, video_tx, stop_token, health_tx)
                });
            }
            LinuxInputConfig::Wayland(input) => {
                ctx.tasks()
                    .spawn_thread("wayland-pipewire-capture-thread", {
                        let stop_token = stop_token.clone();
                        move || capture_wayland(info, input, video_tx, stop_token, health_tx)
                    });
            }
        }

        Ok(Self { info, stop_token })
    }

    fn video_info(&self) -> VideoInfo {
        self.info
    }

    fn stop(&mut self) -> futures::future::BoxFuture<'_, anyhow::Result<()>> {
        self.stop_token.cancel();
        futures::FutureExt::boxed(async { Ok(()) })
    }
}

struct WaylandPortalCapture {
    stream: PortalStream,
    fd: OwnedFd,
    portal_session: WaylandPortalSession,
}

struct PipewireCaptureState {
    format: spa::param::video::VideoInfoRaw,
    scaler: Option<FrameScaler>,
    video_info: VideoInfo,
    crop_bounds: Option<CropBounds>,
    video_crop_meta: bool,
    keep_shape: bool,
    outside_region_logged: bool,
    target: FrameTarget,
    /// Frames a kept stream kept as the newest while nothing was attached.
    parked: Arc<AtomicU64>,
    stop_requested: Arc<AtomicBool>,
    fatal_error: Arc<parking_lot::Mutex<Option<String>>>,
    sent: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    rate_limited: Arc<AtomicU64>,
    capture_clock: Instant,
    cadence_gate: FrameCadenceGate,
    /// Reads frames with a GPU-tiled modifier; `None` without a usable EGL.
    importer: Option<linux_dmabuf_import::DmaBufImporter>,
    imported: Vec<u8>,
}

impl PipewireCaptureState {
    fn set_fatal_error(&self, error: impl Into<String>) {
        let mut fatal_error = self.fatal_error.lock();
        if fatal_error.is_none() {
            *fatal_error = Some(error.into());
        }
    }
}

async fn create_wayland_source_config(
    config: &ScreenCaptureConfig<X11Capture>,
) -> anyhow::Result<(VideoInfo, WaylandInputConfig)> {
    let (portal, kept) = wayland_portal_for_segment(
        &config.config.linux_source,
        config.config.show_cursor,
        Some(&config.config.display),
    )
    .await?;
    if matches!(config.config.linux_source, LinuxCaptureSource::Area) {
        let displays = Display::list();
        let display = displays
            .iter()
            .find(|display| display.id() == config.config.display)
            .map(Display::raw_handle);
        let selected = display
            .and_then(|display| display.logical_bounds())
            .ok_or_else(|| anyhow!("Selected Wayland display is no longer available"))?;
        let same_output = display.is_some_and(|display| {
            portal
                .stream
                .mapping_id()
                .is_some_and(|name| display.is_wayland_output(name))
        });
        tracing::info!(
            position = ?portal.stream.position(),
            size = ?portal.stream.size(),
            mapping_id = ?portal.stream.mapping_id(),
            same_output,
            "Wayland area stream"
        );
        if !wayland_area_matches_display(
            same_output,
            portal.stream.position(),
            portal.stream.size(),
            selected,
            displays.len() == 1,
        ) {
            if kept {
                bail!(WAYLAND_SCREEN_CHANGED);
            }
            bail!("Select the same display in the screen-sharing dialog as the recording area");
        }
    }
    let crop_bounds = match &config.config.linux_source {
        LinuxCaptureSource::Area => config.config.crop_bounds,
        LinuxCaptureSource::Display | LinuxCaptureSource::Window { .. } => None,
    };
    let window = matches!(
        config.config.linux_source,
        LinuxCaptureSource::Window { .. }
    );
    let window_size = if window {
        let probe_started = Instant::now();
        let size = wayland_window_frame_size(&portal).await;
        let probe_ms = probe_started.elapsed().as_millis() as u64;
        match size {
            Ok((width, height)) => {
                tracing::info!(
                    width,
                    height,
                    probe_ms,
                    portal_size = ?portal.stream.size(),
                    "Wayland window recording takes the window's own size"
                );
                i32::try_from(width).ok().zip(i32::try_from(height).ok())
            }
            Err(error) => {
                tracing::warn!(%error, probe_ms, "Wayland window size unknown; using the portal's");
                None
            }
        }
    } else {
        None
    };
    let video_info = wayland_video_info(
        window_size.or(portal.stream.size()),
        config.video_info,
        &config.config.linux_source,
    );

    let node = PipewireNodeInput {
        fd: portal.fd,
        node_id: portal.stream.pipe_wire_node_id(),
        fps: config.config.fps,
        crop_bounds,
        video_crop_meta: window,
        keep_shape: window,
    };
    let frames = match SEGMENT_PORTAL.try_with(|(reuse, _)| reuse.clone()) {
        Ok(reuse) => {
            WaylandFrames::Kept(reuse.capture(video_info, node, &portal.portal_session)?)
        }
        Err(_) => WaylandFrames::Own(node),
    };

    Ok((
        video_info,
        WaylandInputConfig {
            frames,
            portal_session: portal.portal_session,
        },
    ))
}

/// The size a picked window's frames have once cut to the window: GNOME
/// shares a window in a monitor-sized buffer with the window in one corner,
/// and its portal reports the monitor's size, so the stream size alone makes
/// a video that is mostly black. Read from one frame of a second connection
/// to the same stream.
async fn wayland_window_frame_size(portal: &WaylandPortalCapture) -> anyhow::Result<(u32, u32)> {
    let proxy: Screencast<'static> = Screencast::new()
        .await
        .context("connect to XDG Desktop Portal ScreenCast")?;
    let fd = proxy
        .open_pipe_wire_remote(&portal.portal_session.session)
        .await
        .context("open PipeWire remote to size the Wayland window")?;
    let frame = first_wayland_window_frame(fd, portal.stream.pipe_wire_node_id()).await?;
    Ok((frame.inner.width() & !1, frame.inner.height() & !1))
}

async fn open_wayland_portal(
    source: &LinuxCaptureSource,
    show_cursor: bool,
    display: Option<&DisplayId>,
) -> anyhow::Result<WaylandPortalCapture> {
    let proxy: Screencast<'static> = Screencast::new()
        .await
        .context("connect to XDG Desktop Portal ScreenCast")?;
    let cursor_mode = if show_cursor {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    };
    portal_grants::open(&proxy, source, cursor_mode, display).await
}

async fn request_wayland_portal(
    proxy: &Screencast<'static>,
    source: &LinuxCaptureSource,
    cursor_mode: CursorMode,
    restore_token: Option<&str>,
    persist_mode: PersistMode,
) -> anyhow::Result<(WaylandPortalCapture, Option<String>)> {
    let session = proxy
        .create_session()
        .await
        .context("create XDG Desktop Portal ScreenCast session")?;
    let portal_session = WaylandPortalSession::new(session);

    proxy
        .select_sources(
            &portal_session.session,
            cursor_mode,
            wayland_source_type(source),
            false,
            restore_token,
            persist_mode,
        )
        .await
        .context("select Wayland screen capture source")?;

    let response = proxy
        .start(&portal_session.session, None)
        .await
        .context("start Wayland screen capture portal request")?
        .response()
        .context("Wayland screen capture portal request was cancelled")?;
    let stream = response
        .streams()
        .first()
        .cloned()
        .ok_or_else(|| anyhow!("Wayland screen capture portal did not return a stream"))?;
    let fd = proxy
        .open_pipe_wire_remote(&portal_session.session)
        .await
        .context("open PipeWire remote for Wayland screen capture")?;

    Ok((
        WaylandPortalCapture {
            stream,
            fd,
            portal_session,
        },
        response.restore_token().map(str::to_string),
    ))
}

pub(crate) fn prefers_wayland_portal() -> bool {
    prefers_wayland_environment(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
    )
}

fn prefers_wayland_environment(wayland: bool, x11: bool, session: Option<&str>) -> bool {
    wayland && (!x11 || session.is_some_and(|session| session.eq_ignore_ascii_case("wayland")))
}

fn wayland_source_type(source: &LinuxCaptureSource) -> ashpd::enumflags2::BitFlags<SourceType> {
    match source {
        LinuxCaptureSource::Window { .. } => SourceType::Window.into(),
        LinuxCaptureSource::Display | LinuxCaptureSource::Area => SourceType::Monitor.into(),
    }
}

/// `same_output`: the stream's `mapping_id` names the selected output. Some
/// portals (xdg-desktop-portal-hyprland 1.5) report position (0, 0) and the
/// buffer size for every monitor, so only the name tells them apart.
fn wayland_area_matches_display(
    same_output: bool,
    stream_position: Option<(i32, i32)>,
    stream_size: Option<(i32, i32)>,
    selected: LogicalBounds,
    only_display: bool,
) -> bool {
    if same_output {
        return true;
    }
    stream_position.map_or(only_display, |(x, y)| {
        f64::from(x) == selected.position().x() && f64::from(y) == selected.position().y()
    }) && stream_size.map_or(only_display, |(width, height)| {
        f64::from(width) == selected.size().width() && f64::from(height) == selected.size().height()
    })
}

fn wayland_video_info(
    stream_size: Option<(i32, i32)>,
    fallback: VideoInfo,
    source: &LinuxCaptureSource,
) -> VideoInfo {
    // Portal sizes use compositor coordinates; configured monitor sizes already
    // include physical scaling and the requested capture resolution limit.
    if !matches!(source, LinuxCaptureSource::Window { .. }) {
        return fallback;
    }

    let Some((width, height)) = stream_size else {
        return fallback;
    };
    if width <= 0 || height <= 0 {
        return fallback;
    }

    VideoInfo::from_raw_ffmpeg(
        fallback.pixel_format,
        ensure_even(width as u32),
        ensure_even(height as u32),
        fallback.fps(),
    )
}

fn capture_wayland(
    video_info: VideoInfo,
    input: WaylandInputConfig,
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
) -> anyhow::Result<()> {
    let WaylandInputConfig {
        frames,
        portal_session: _portal_session,
    } = input;
    match frames {
        WaylandFrames::Own(node) => capture_pipewire_node(
            video_info,
            node,
            FrameTarget::Fixed {
                video_tx,
                health_tx,
            },
            stop_token,
        ),
        WaylandFrames::Kept(capture) => {
            follow_kept_capture(capture, video_tx, health_tx, stop_token)
        }
    }
}

/// How long a window screenshot waits for the window's first frame once the
/// user has picked it.
const WAYLAND_WINDOW_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const WAYLAND_WINDOW_FRAME_FPS: u32 = 30;

/// One frame of a window the user picks in the desktop's own window picker
/// (the ScreenCast portal's window source): Wayland lets no app find or grab
/// another app's window itself. The frame keeps the size the compositor
/// shares it at.
pub(crate) async fn capture_wayland_window_frame(id: WindowId) -> anyhow::Result<image::RgbImage> {
    let WaylandPortalCapture {
        stream,
        fd,
        portal_session,
    } = open_wayland_portal(&LinuxCaptureSource::Window { id }, false, None).await?;
    let node_id = stream.pipe_wire_node_id();
    tracing::info!(
        node_id,
        size = ?stream.size(),
        "window picked for a screenshot; waiting for its frame"
    );
    let frame = first_wayland_window_frame(fd, node_id).await;
    drop(portal_session);
    let frame = frame?;
    tracing::info!(
        width = frame.inner.width(),
        height = frame.inner.height(),
        "window frame received"
    );
    bgrz_frame_to_rgb(&frame.inner)
}

async fn first_wayland_window_frame(fd: OwnedFd, node_id: u32) -> anyhow::Result<FFmpegVideoFrame> {
    let (video_tx, mut video_rx) = mpsc::channel(2);
    let (health_tx, _health_rx) = tokio::sync::mpsc::channel(16);
    let stop = CancellationToken::new();
    let capture = tokio::task::spawn_blocking({
        let stop = stop.clone();
        move || {
            capture_pipewire_node(
                native_size_video_info(),
                PipewireNodeInput {
                    fd,
                    node_id,
                    fps: WAYLAND_WINDOW_FRAME_FPS,
                    crop_bounds: None,
                    video_crop_meta: true,
                    keep_shape: false,
                },
                FrameTarget::Fixed {
                    video_tx,
                    health_tx,
                },
                stop,
            )
        }
    });
    let frame = tokio::time::timeout(WAYLAND_WINDOW_FRAME_TIMEOUT, video_rx.next()).await;
    stop.cancel();
    drop(video_rx);
    // The capture loop checks the stop every 20 ms; a PipeWire call that never
    // returns must not hold the caller up with it.
    let ended = match tokio::time::timeout(Duration::from_secs(3), capture).await {
        Ok(joined) => joined.context("Wayland window capture task failed")?,
        Err(_) => Err(anyhow!("The window capture did not stop")),
    };
    match frame {
        Ok(Some(frame)) => {
            if let Err(error) = ended {
                tracing::debug!(%error, "Wayland window stream ended after its frame");
            }
            Ok(frame)
        }
        Ok(None) => Err(ended
            .err()
            .unwrap_or_else(|| anyhow!("The window stream ended before its first frame"))),
        Err(_) => Err(anyhow!(
            "The selected window shared no frame within {} seconds",
            WAYLAND_WINDOW_FRAME_TIMEOUT.as_secs()
        )),
    }
}

/// No size: frames keep the size they arrive at (see [`prepare_pipewire_frame`]).
fn native_size_video_info() -> VideoInfo {
    VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 0, 0, WAYLAND_WINDOW_FRAME_FPS)
}

fn bgrz_frame_to_rgb(frame: &ffmpeg::frame::Video) -> anyhow::Result<image::RgbImage> {
    if frame.format() != ffmpeg::format::Pixel::BGRZ {
        bail!("Unexpected window frame format {:?}", frame.format());
    }
    let (width, height) = (frame.width(), frame.height());
    if width == 0 || height == 0 {
        bail!("The window frame is empty");
    }
    let stride = frame.stride(0);
    let data = frame.data(0);
    let row_len = width as usize * 4;
    if stride < row_len || data.len() < stride * (height as usize - 1) + row_len {
        bail!("The window frame is shorter than its size");
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for row in data.chunks(stride).take(height as usize) {
        for pixel in row[..row_len].chunks_exact(4) {
            rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
    }
    image::RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| anyhow!("The window frame could not be read"))
}

/// A PipeWire video node to capture: the portal's remote and node, or in
/// tests any producer on a PipeWire daemon.
struct PipewireNodeInput {
    fd: OwnedFd,
    node_id: u32,
    fps: u32,
    crop_bounds: Option<CropBounds>,
    /// Cut each frame to the region the producer marks as its content
    /// (`SPA_META_VideoCrop`): GNOME shares a window in a monitor-sized
    /// buffer with the window in one corner.
    video_crop_meta: bool,
    /// A window recording: frames whose size differs from the video's (the
    /// window was resized) are fitted into it with their shape kept.
    keep_shape: bool,
}

/// How long a resumed segment waits for the kept stream's first frame before
/// it starts with the last frame before the pause.
const KEPT_STREAM_FALLBACK_AFTER: Duration = Duration::from_millis(200);

fn capture_pipewire_node(
    video_info: VideoInfo,
    input: PipewireNodeInput,
    target: FrameTarget,
    stop_token: CancellationToken,
) -> anyhow::Result<()> {
    let stop_requested = Arc::new(AtomicBool::new(false));
    let fatal_error = Arc::new(parking_lot::Mutex::new(None));
    let sent = Arc::new(AtomicU64::new(0));
    let dropped = Arc::new(AtomicU64::new(0));
    let rate_limited = Arc::new(AtomicU64::new(0));
    let parked = Arc::new(AtomicU64::new(0));
    let self_mapped_before = PIPEWIRE_SELF_MAPPED_FRAMES.load(Ordering::Relaxed);
    PIPEWIRE_MAPPING_CHECK_REFUSED.store(false, Ordering::Relaxed);
    let started = Instant::now();
    let kept_frames = match &target {
        FrameTarget::Kept(frames) => Some(frames.clone()),
        FrameTarget::Fixed { .. } => None,
    };

    let thread_loop = unsafe { pw::thread_loop::ThreadLoopBox::new(Some("cap-wayland"), None) }
        .context("create PipeWire thread loop")?;
    let context = pw::context::ContextBox::new(thread_loop.loop_(), None)
        .context("create PipeWire context")?;
    let core = context
        .connect_fd(input.fd, None)
        .context("connect to PipeWire remote")?;

    let mut importer = match linux_dmabuf_import::DmaBufImporter::new() {
        Ok(importer) => Some(importer),
        Err(error) => {
            tracing::info!(%error, "no GPU import for tiled DMA-BUF screencasts");
            None
        }
    };
    let imported_params = importer
        .as_mut()
        .map(|importer| pipewire_imported_format_params(input.fps, importer))
        .unwrap_or_default();

    let state = PipewireCaptureState {
        format: Default::default(),
        scaler: None,
        video_info,
        crop_bounds: input.crop_bounds,
        video_crop_meta: input.video_crop_meta,
        keep_shape: input.keep_shape,
        outside_region_logged: false,
        target,
        parked: parked.clone(),
        stop_requested: stop_requested.clone(),
        fatal_error: fatal_error.clone(),
        sent: sent.clone(),
        dropped: dropped.clone(),
        rate_limited: rate_limited.clone(),
        capture_clock: started,
        cadence_gate: FrameCadenceGate::new(1_000_000_000 / i64::from(input.fps.max(1))),
        importer,
        imported: Vec::new(),
    };

    let stream = pw::stream::StreamBox::new(
        &core,
        "cap-wayland-screen",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .context("create PipeWire screen capture stream")?;

    let _listener = stream
        .add_local_listener_with_user_data(state)
        .state_changed(|_, state, _, new| match new {
            pw::stream::StreamState::Error(error) => {
                state.set_fatal_error(format!("PipeWire screen capture stream failed: {error}"));
            }
            // A kept stream only disconnects when the compositor ends it.
            pw::stream::StreamState::Unconnected
                if matches!(state.target, FrameTarget::Kept(_))
                    && !state.stop_requested.load(Ordering::Relaxed) =>
            {
                state.set_fatal_error("The shared screen stopped streaming");
            }
            _ => {}
        })
        .param_changed(|stream, state, id, param| {
            match update_pipewire_format(state, id, param) {
                Ok(change @ (PipewireFormatChange::DmaBuf | PipewireFormatChange::Memory))
                    if state.video_crop_meta =>
                {
                    if let Err(error) =
                        request_crop_meta(stream, change == PipewireFormatChange::DmaBuf)
                    {
                        state.set_fatal_error(error.to_string());
                    }
                }
                Ok(PipewireFormatChange::DmaBuf) => {
                    // A compositor that only shares DMA-BUFs (niri) still has to
                    // be told the consumer takes them.
                    if let Err(error) = request_dmabuf_buffers(stream) {
                        state.set_fatal_error(error.to_string());
                    }
                }
                Ok(PipewireFormatChange::None | PipewireFormatChange::Memory) => {}
                Err(error) => state.set_fatal_error(error.to_string()),
            }
        })
        .process(|stream, state| {
            if state.stop_requested.load(Ordering::Relaxed) {
                return;
            }

            match process_pipewire_frame(stream, state) {
                Ok(Some(StallSendOutcome::Sent)) => {
                    state.sent.fetch_add(1, Ordering::Relaxed);
                }
                Ok(Some(StallSendOutcome::StalledAndDropped { .. })) => {
                    state.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Ok(Some(StallSendOutcome::Disconnected)) => {
                    // A kept stream detached under its sink lock already.
                    if matches!(state.target, FrameTarget::Fixed { .. }) {
                        state.stop_requested.store(true, Ordering::Relaxed);
                    }
                }
                Ok(None) => {}
                Err(error) => state.set_fatal_error(error.to_string()),
            }
        })
        .register()
        .context("register PipeWire stream listener")?;

    // Shared memory first, so compositors that offer it (GNOME, KDE, wlroots)
    // keep negotiating it; LINEAR DMA-BUFs for those that share nothing else.
    // Shared memory, then LINEAR DMA-BUFs, both read on the CPU; then the
    // tiled modifiers a GPU can import, for compositors that cannot render
    // LINEAR. PipeWire takes the first offer the producer can meet.
    let mut param_bytes = vec![
        pipewire_format_param(input.fps)?,
        pipewire_dmabuf_format_param(input.fps)?,
    ];
    param_bytes.extend(imported_params);
    let mut params = param_bytes
        .iter()
        .map(|bytes| {
            spa::pod::Pod::from_bytes(bytes)
                .ok_or_else(|| anyhow!("create PipeWire format parameter"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    stream
        .connect(
            spa::utils::Direction::Input,
            Some(input.node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .context("connect PipeWire stream to portal node")?;

    thread_loop.start();

    let mut active = true;
    let mut attached_once = false;
    let mut activity_error_logged = false;
    while !stop_token.is_cancelled() && !stop_requested.load(Ordering::Relaxed) {
        if fatal_error.lock().is_some() {
            break;
        }
        // A kept stream is inactive while no segment records, so the
        // compositor stops rendering frames for it during a pause.
        if let Some(frames) = &kept_frames {
            let attached = frames.sink.lock().is_some();
            attached_once |= attached;
            if attached_once && attached != active {
                let _lock = thread_loop.lock();
                if attached && frames.reactivated_at.lock().is_none() {
                    *frames.reactivated_at.lock() = Some(Instant::now());
                }
                match stream.set_active(attached) {
                    Ok(()) => {
                        active = attached;
                        activity_error_logged = false;
                        frames.inactive.store(!attached, Ordering::Relaxed);
                        if !attached {
                            // Not sent on attach: the resumed segment starts
                            // with the stream's next frame, or this one if
                            // none comes.
                            let newest = frames.latest.lock().take();
                            if newest.is_some() {
                                *frames.fallback.lock() = newest;
                            }
                        }
                        tracing::info!(active, "kept Wayland stream activity changed");
                    }
                    Err(error) if !activity_error_logged => {
                        activity_error_logged = true;
                        tracing::error!(%error, attached, "set the kept Wayland stream's activity");
                    }
                    Err(_) => {}
                }
            }
            if attached {
                let mut sink = frames.sink.lock();
                let waited = (*frames.reactivated_at.lock())
                    .filter(|at| at.elapsed() >= KEPT_STREAM_FALLBACK_AFTER);
                if let (Some(at), Some(target)) = (waited, sink.as_mut()) {
                    frames.reactivated_at.lock().take();
                    if let Some(frame) = frames.fallback.lock().take() {
                        tracing::info!(
                            "kept Wayland stream sent no frame after resume: the last frame before the pause starts the segment"
                        );
                        *frames.latest.lock() = share_frame(&frame);
                        let _ = target.video_tx.try_send(FFmpegVideoFrame {
                            inner: frame,
                            timestamp: Timestamp::Instant(at),
                        });
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    stop_requested.store(true, Ordering::Relaxed);
    thread_loop.stop();

    let error = fatal_error.lock().take();
    tracing::info!(
        sent = sent.load(Ordering::Relaxed),
        dropped = dropped.load(Ordering::Relaxed),
        rate_limited = rate_limited.load(Ordering::Relaxed),
        parked = parked.load(Ordering::Relaxed),
        self_mapped = PIPEWIRE_SELF_MAPPED_FRAMES
            .load(Ordering::Relaxed)
            .saturating_sub(self_mapped_before),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "Linux Wayland PipeWire capture stopped"
    );

    if let Some(error) = error {
        Err(anyhow!(error))
    } else {
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PipewireFormatChange {
    None,
    Memory,
    DmaBuf,
}

fn update_pipewire_format(
    state: &mut PipewireCaptureState,
    id: u32,
    param: Option<&spa::pod::Pod>,
) -> anyhow::Result<PipewireFormatChange> {
    let Some(param) = param else {
        return Ok(PipewireFormatChange::None);
    };
    if id != spa::param::ParamType::Format.as_raw() {
        return Ok(PipewireFormatChange::None);
    }

    let (media_type, media_subtype) =
        spa::param::format_utils::parse_format(param).context("parse PipeWire stream format")?;
    if media_type != spa::param::format::MediaType::Video
        || media_subtype != spa::param::format::MediaSubtype::Raw
    {
        return Ok(PipewireFormatChange::None);
    }

    let mut format = spa::param::video::VideoInfoRaw::default();
    format
        .parse(param)
        .context("parse PipeWire raw video format")?;
    pipewire_pixel_format(format.format()).ok_or_else(|| {
        anyhow!(
            "Unsupported PipeWire screen capture pixel format: {:?}",
            format.format()
        )
    })?;
    state.format = format;

    let dmabuf = param.as_object().is_ok_and(|object| {
        object
            .find_prop(spa::utils::Id(
                spa::param::format::FormatProperties::VideoModifier.0,
            ))
            .is_some()
    });
    if dmabuf {
        tracing::info!(
            modifier = format.modifier(),
            format = ?format.format(),
            "PipeWire screen capture negotiated DMA-BUF frames"
        );
    }
    Ok(if dmabuf {
        PipewireFormatChange::DmaBuf
    } else {
        PipewireFormatChange::Memory
    })
}

/// Asks for each buffer's crop region, and for DMA-BUFs as
/// [`request_dmabuf_buffers`] does when `dmabuf`.
fn request_crop_meta(stream: &pw::stream::Stream, dmabuf: bool) -> anyhow::Result<()> {
    let meta = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamMeta,
        spa::param::ParamType::Meta,
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_type,
            spa::pod::Value::Id(spa::utils::Id(spa::sys::SPA_META_VideoCrop)),
        ),
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_size,
            spa::pod::Value::Int(std::mem::size_of::<spa::sys::spa_meta_region>() as i32),
        )
    );
    let mut params = vec![serialize_pod(meta, "PipeWire crop metadata parameter")?];
    if dmabuf {
        params.push(dmabuf_buffers_param()?);
    }
    let mut pods = params
        .iter()
        .map(|bytes| {
            spa::pod::Pod::from_bytes(bytes)
                .ok_or_else(|| anyhow!("create PipeWire stream parameter"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    stream
        .update_params(&mut pods)
        .context("ask PipeWire for the screen capture crop region")
}

fn request_dmabuf_buffers(stream: &pw::stream::Stream) -> anyhow::Result<()> {
    let bytes = dmabuf_buffers_param()?;
    let pod = spa::pod::Pod::from_bytes(&bytes)
        .ok_or_else(|| anyhow!("create PipeWire buffers parameter"))?;
    stream
        .update_params(&mut [pod])
        .context("ask PipeWire for DMA-BUF screen capture buffers")
}

fn dmabuf_buffers_param() -> anyhow::Result<Vec<u8>> {
    let dmabuf = 1 << spa::buffer::DataType::DmaBuf.as_raw();
    let object = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamBuffers,
        spa::param::ParamType::Buffers,
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Flags {
                    default: dmabuf,
                    flags: vec![dmabuf],
                },
            ))),
        )
    );
    serialize_pod(object, "PipeWire buffers parameter")
}

/// A DMA-BUF or memfd PipeWire did not map readable, mapped for reading one frame. LINEAR
/// buffers are plain rows a CPU can read once the kernel syncs the buffer.
struct DmaBufMapping {
    fd: std::os::fd::RawFd,
    pointer: *mut libc::c_void,
    len: usize,
}

const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_END: u64 = 1 << 2;

impl DmaBufMapping {
    fn map(fd: std::os::fd::RawFd, minimum_len: usize) -> anyhow::Result<Self> {
        if fd < 0 {
            bail!("PipeWire screen capture DMA-BUF had no file descriptor");
        }
        let size = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
        let len = usize::try_from(size)
            .ok()
            .filter(|len| *len > 0)
            .unwrap_or(minimum_len);
        if len < minimum_len {
            bail!(
                "PipeWire screen capture DMA-BUF holds {len} bytes, the frame needs {minimum_len}"
            );
        }
        let pointer = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if pointer == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error())
                .context("map the PipeWire screen capture DMA-BUF");
        }
        let mapping = Self { fd, pointer, len };
        mapping
            .sync(DMA_BUF_SYNC_READ)
            .context("sync the PipeWire screen capture DMA-BUF for reading")?;
        Ok(mapping)
    }

    /// The kernel's DMA-BUF read fence. A buffer that is not a DMA-BUF (a
    /// memfd standing in for one) has none and answers ENOTTY.
    fn sync(&self, flags: u64) -> std::io::Result<()> {
        let sync = flags;
        loop {
            let result = unsafe { libc::ioctl(self.fd, DMA_BUF_IOCTL_SYNC, &sync as *const u64) };
            if result == 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EINTR | libc::EAGAIN) => continue,
                Some(libc::ENOTTY) => return Ok(()),
                _ => return Err(error),
            }
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.pointer as *const u8, self.len) }
    }
}

impl Drop for DmaBufMapping {
    fn drop(&mut self) {
        if let Err(error) = self.sync(DMA_BUF_SYNC_READ | DMA_BUF_SYNC_END) {
            tracing::warn!(%error, "ending the PipeWire screen capture DMA-BUF read failed");
        }
        unsafe {
            libc::munmap(self.pointer, self.len);
        }
    }
}

fn serialize_pod(object: spa::pod::Object, what: &str) -> anyhow::Result<Vec<u8>> {
    Ok(spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|error| anyhow!("serialize {what}: {error:?}"))?
    .0
    .into_inner())
}

fn process_pipewire_frame(
    stream: &pw::stream::Stream,
    state: &mut PipewireCaptureState,
) -> anyhow::Result<Option<StallSendOutcome>> {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return Ok(None);
    };
    let crop_bounds = if state.video_crop_meta {
        buffer
            .find_meta::<spa::buffer::meta::MetaVideoCrop>()
            .map(|crop| crop.meta_region().clone())
            .filter(|region| region.is_valid())
            .map(|region| {
                CropBounds::new(
                    PhysicalPosition::new(
                        f64::from(region.position().x),
                        f64::from(region.position().y),
                    ),
                    PhysicalSize::new(
                        f64::from(region.size().width),
                        f64::from(region.size().height),
                    ),
                )
            })
            .or(state.crop_bounds)
    } else {
        state.crop_bounds
    };
    let crop_bounds = if state.keep_shape {
        let size = state.format.size();
        let inside = region_inside(crop_bounds, size.width, size.height);
        if crop_bounds.is_some() && inside.is_none() && !state.outside_region_logged {
            state.outside_region_logged = true;
            tracing::warn!(
                region = ?crop_bounds,
                width = size.width,
                height = size.height,
                "Wayland window region is outside its buffer; recording the whole buffer"
            );
        }
        even_region(inside, size.width, size.height)
    } else {
        crop_bounds
    };
    let datas = buffer.datas_mut();
    if datas.is_empty() {
        return Ok(None);
    }

    let captured_at = Instant::now();
    let ticks = i64::try_from(
        captured_at
            .saturating_duration_since(state.capture_clock)
            .as_nanos(),
    )
    .unwrap_or(i64::MAX);
    // Before the first segment attaches, every frame replaces the kept newest
    // one, so the first frame shows the screen as it is.
    let parked = matches!(&state.target, FrameTarget::Kept(frames) if frames.sink.lock().is_none());
    if !parked && !state.cadence_gate.admit(ticks) {
        state.rate_limited.fetch_add(1, Ordering::Relaxed);
        return Ok(None);
    }

    let modifier = state.format.modifier();
    let tiled = datas[0].type_() == spa::buffer::DataType::DmaBuf
        && modifier != linux_dmabuf_import::DRM_FORMAT_MOD_LINEAR
        && modifier != linux_dmabuf_import::DRM_FORMAT_MOD_INVALID;
    let raw_frame = if tiled {
        let Some(importer) = state.importer.as_mut() else {
            bail!("PipeWire screen capture sent a tiled DMA-BUF Cap cannot import");
        };
        imported_pipewire_frame(
            &datas[0],
            state.format,
            crop_bounds,
            importer,
            &mut state.imported,
        )?
    } else {
        frame_from_pipewire_data(&mut datas[0], state.format, crop_bounds)?
    };
    let Some(raw_frame) = raw_frame else {
        return Ok(Some(StallSendOutcome::StalledAndDropped { waited_ms: 0 }));
    };
    let frame = if state.keep_shape {
        fit_pipewire_frame(raw_frame, &mut state.scaler, state.video_info)?
    } else {
        prepare_pipewire_frame(raw_frame, &mut state.scaler, state.video_info)?
    };
    let frame = FFmpegVideoFrame {
        inner: frame,
        timestamp: Timestamp::Instant(captured_at),
    };

    match &mut state.target {
        FrameTarget::Fixed {
            video_tx,
            health_tx,
        } => Ok(Some(send_with_stall_budget_futures(
            video_tx,
            frame,
            "linux-wayland-video",
            health_tx,
        ))),
        FrameTarget::Kept(frames) => {
            let mut sink = frames.sink.lock();
            match sink.as_mut() {
                Some(attached) => {
                    if let Some(at) = frames.reactivated_at.lock().take() {
                        frames.fallback.lock().take();
                        tracing::info!(
                            after_ms = at.elapsed().as_millis() as u64,
                            "kept Wayland stream: first frame after it was made active"
                        );
                    }
                    let newest = share_frame(&frame.inner);
                    let outcome = send_with_stall_budget_futures(
                        &mut attached.video_tx,
                        frame,
                        "linux-wayland-video",
                        &attached.health_tx,
                    );
                    if let Some(newest) = newest {
                        *frames.latest.lock() = Some(newest);
                    }
                    // Its segment is gone: detach under the same lock, so a
                    // newer segment's sink is never the one removed.
                    if matches!(outcome, StallSendOutcome::Disconnected) {
                        *sink = None;
                    }
                    Ok(Some(outcome))
                }
                None => {
                    state.parked.fetch_add(1, Ordering::Relaxed);
                    if !frames.inactive.load(Ordering::Relaxed) {
                        *frames.latest.lock() = Some(frame.inner);
                    }
                    Ok(None)
                }
            }
        }
    }
}

/// A region that starts outside its buffer would end the recording when read,
/// so a window recording drops it and reads the whole buffer.
fn region_inside(
    crop_bounds: Option<CropBounds>,
    source_width: u32,
    source_height: u32,
) -> Option<CropBounds> {
    crop_bounds.filter(|crop| {
        let (x, y) = (crop.position().x(), crop.position().y());
        x.is_finite()
            && y.is_finite()
            && x.max(0.0).floor() < f64::from(source_width)
            && y.max(0.0).floor() < f64::from(source_height)
    })
}

/// The region of a buffer to read, cut to whole even sizes: the video takes
/// even sizes, and dropping a window's odd last row or column keeps its
/// frames unscaled.
fn even_region(
    crop_bounds: Option<CropBounds>,
    source_width: u32,
    source_height: u32,
) -> Option<CropBounds> {
    let (x, y, width, height) = match crop_bounds {
        Some(crop) => (
            crop.position().x(),
            crop.position().y(),
            crop.size().width(),
            crop.size().height(),
        ),
        None => (0.0, 0.0, f64::from(source_width), f64::from(source_height)),
    };
    let even = |value: f64| ((value.max(0.0).floor() as u32) & !1).max(2);
    let (even_width, even_height) = (even(width), even(height));
    if crop_bounds.is_none() && even_width == source_width && even_height == source_height {
        return None;
    }
    Some(CropBounds::new(
        PhysicalPosition::new(x, y),
        PhysicalSize::new(f64::from(even_width), f64::from(even_height)),
    ))
}

fn fitted_placement(
    width: u32,
    height: u32,
    video_width: u32,
    video_height: u32,
) -> (u32, u32, u32, u32) {
    let scale = (f64::from(video_width) / f64::from(width.max(1)))
        .min(f64::from(video_height) / f64::from(height.max(1)));
    let fit = |value: u32, limit: u32| {
        (((f64::from(value) * scale).round() as u32).min(limit) & !1).max(2)
    };
    let (fit_width, fit_height) = (fit(width, video_width), fit(height, video_height));
    (
        fit_width,
        fit_height,
        (video_width - fit_width) / 2,
        (video_height - fit_height) / 2,
    )
}

/// A window frame for a video of a fixed size: as is when it has that size,
/// otherwise scaled to fit with its shape kept and centred on black, so a
/// window resized during a recording is never stretched.
fn fit_pipewire_frame(
    frame: ffmpeg::frame::Video,
    scaler: &mut Option<FrameScaler>,
    output: VideoInfo,
) -> anyhow::Result<ffmpeg::frame::Video> {
    if output.width == 0
        || output.height == 0
        || (frame.width() == output.width && frame.height() == output.height)
        || output.pixel_format != ffmpeg::format::Pixel::BGRZ
    {
        return prepare_pipewire_frame(frame, scaler, output);
    }
    let (width, height, x, y) =
        fitted_placement(frame.width(), frame.height(), output.width, output.height);
    let fitted = prepare_pipewire_frame(
        frame,
        scaler,
        VideoInfo {
            width,
            height,
            ..output
        },
    )?;
    let mut placed = ffmpeg::frame::Video::new(output.pixel_format, output.width, output.height);
    placed.data_mut(0).fill(0);
    let (source_stride, target_stride) = (fitted.stride(0), placed.stride(0));
    let row = width as usize * 4;
    for line in 0..height as usize {
        let source = line * source_stride;
        let target = (y as usize + line) * target_stride + x as usize * 4;
        placed.data_mut(0)[target..target + row]
            .copy_from_slice(&fitted.data(0)[source..source + row]);
    }
    placed.set_pts(fitted.pts());
    Ok(placed)
}

fn prepare_pipewire_frame(
    frame: ffmpeg::frame::Video,
    scaler: &mut Option<FrameScaler>,
    output: VideoInfo,
) -> anyhow::Result<ffmpeg::frame::Video> {
    // A one-frame capture asks for no size: keep the frame's own.
    let output = if output.width == 0 || output.height == 0 {
        VideoInfo {
            width: frame.width(),
            height: frame.height(),
            ..output
        }
    } else {
        output
    };
    if frame.format() == output.pixel_format
        && frame.width() == output.width
        && frame.height() == output.height
    {
        return Ok(frame);
    }

    if scaler.is_none() {
        *scaler = Some(FrameScaler::new(
            frame.format(),
            frame.width(),
            frame.height(),
            output,
        )?);
    }

    scaler
        .as_mut()
        .expect("PipeWire frame scaler initialized")
        .scale(&frame, output)
}

/// Frames Cap mapped itself because PipeWire's mapping could not be read.
static PIPEWIRE_SELF_MAPPED_FRAMES: AtomicU64 = AtomicU64::new(0);
/// Whether this capture has logged that the mapping check was refused.
static PIPEWIRE_MAPPING_CHECK_REFUSED: AtomicBool = AtomicBool::new(false);

/// Whether both ends of a block PipeWire mapped can be read. PipeWire maps a
/// block with one call, so its ends answer for all of it. The kernel does the
/// read, so an unreadable page is an error here instead of a fault; any
/// failure, a refused call included, counts as unreadable.
fn mapping_is_readable(pointer: *const u8, len: usize) -> bool {
    if pointer.is_null() || len == 0 {
        return false;
    }
    let mut probe = [0u8; 2];
    let local = libc::iovec {
        iov_base: probe.as_mut_ptr().cast(),
        iov_len: probe.len(),
    };
    let remote = [
        libc::iovec {
            iov_base: pointer as *mut libc::c_void,
            iov_len: 1,
        },
        libc::iovec {
            iov_base: pointer.wrapping_add(len - 1) as *mut libc::c_void,
            iov_len: 1,
        },
    ];
    let read = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, remote.as_ptr(), 2, 0) };
    if read < 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EFAULT)
            && !PIPEWIRE_MAPPING_CHECK_REFUSED.swap(true, Ordering::Relaxed)
        {
            tracing::debug!(
                %error,
                "PipeWire screen capture mapping could not be checked; reading buffers through their file descriptor"
            );
        }
    }
    read == 2
}

fn frame_from_pipewire_data(
    data: &mut spa::buffer::Data,
    format: spa::param::video::VideoInfoRaw,
    crop_bounds: Option<CropBounds>,
) -> anyhow::Result<Option<ffmpeg::frame::Video>> {
    let (pixel_format, bytes_per_pixel) =
        pipewire_pixel_format(format.format()).ok_or_else(|| {
            anyhow!(
                "Unsupported PipeWire screen capture pixel format: {:?}",
                format.format()
            )
        })?;
    let size = format.size();
    let source_width = size.width as usize;
    let source_height = size.height as usize;
    if source_width == 0 || source_height == 0 {
        bail!("PipeWire screen capture stream did not provide frame dimensions");
    }

    let chunk_flags = data.chunk().flags();
    let chunk_stride = data.chunk().stride();
    let chunk_offset = data.chunk().offset();
    let chunk_size = data.chunk().size();
    if chunk_flags.contains(spa::buffer::ChunkFlags::CORRUPTED) {
        tracing::warn!("PipeWire screen capture frame was marked corrupted; skipping frame");
        return Ok(None);
    }
    if chunk_stride < 0 {
        bail!("PipeWire screen capture frame used a negative stride");
    }

    let source_stride = if chunk_stride > 0 {
        chunk_stride as usize
    } else {
        source_width * bytes_per_pixel
    };
    let (crop_x, crop_y, crop_width, crop_height) =
        pipewire_crop(source_width, source_height, crop_bounds)?;
    let mut offset = chunk_offset as usize;
    let dmabuf_fd = (data.type_() == spa::buffer::DataType::DmaBuf).then(|| data.fd() as i32);
    let fd = matches!(
        data.type_(),
        spa::buffer::DataType::DmaBuf | spa::buffer::DataType::MemFd
    )
    .then(|| data.fd() as i32);
    let (mapped, mapped_len, map_offset) = {
        let raw = data.as_raw();
        (
            raw.data as *const u8,
            raw.maxsize as usize,
            raw.mapoffset as usize,
        )
    };
    // xdg-desktop-portal-wlr shares memfds without SPA_DATA_FLAG_READABLE.
    // PipeWire from 1.5.81 maps a buffer by its flags, so those arrive
    // PROT_NONE and reading them segfaults (#4560); older PipeWire maps them
    // readable whatever the flags say, so the mapping itself is asked.
    let readable = fd.is_none()
        || data.flags().contains(spa::buffer::DataFlags::READABLE)
        || mapping_is_readable(mapped, mapped_len);
    let mapping;
    let source: &[u8] = match readable.then(|| data.data()).flatten() {
        Some(source) => source,
        None => {
            let Some(fd) = fd else {
                bail!("PipeWire screen capture buffer was not memory-mapped");
            };
            PIPEWIRE_SELF_MAPPED_FRAMES.fetch_add(1, Ordering::Relaxed);
            offset += map_offset;
            mapping = DmaBufMapping::map(fd, offset + source_stride * source_height)?;
            mapping.bytes()
        }
    };
    // DMA-BUF producers may leave the chunk size unset (the PipeWire DMA-BUF
    // docs tell consumers to ignore it), so the mapping bounds the frame.
    let source_limit = if chunk_size > 0 && dmabuf_fd.is_none() {
        offset
            .checked_add(chunk_size as usize)
            .map(|limit| limit.min(source.len()))
            .ok_or_else(|| anyhow!("PipeWire screen capture frame size overflowed"))?
    } else {
        source.len()
    };
    let row_bytes = crop_width * bytes_per_pixel;

    let mut frame = ffmpeg::frame::Video::new(pixel_format, crop_width as u32, crop_height as u32);
    let target_stride = frame.stride(0);
    if target_stride < row_bytes {
        bail!(
            "PipeWire target frame stride was too small: {} for {}x{}",
            target_stride,
            crop_width,
            crop_height
        );
    }

    for y in 0..crop_height {
        let source_start = offset + (crop_y + y) * source_stride + crop_x * bytes_per_pixel;
        let source_end = source_start + row_bytes;
        if source_end > source_limit {
            bail!(
                "PipeWire screen capture frame was too small: {} bytes for {}x{}",
                source.len(),
                source_width,
                source_height
            );
        }

        let target_start = y * target_stride;
        frame.data_mut(0)[target_start..target_start + row_bytes]
            .copy_from_slice(&source[source_start..source_end]);
    }

    Ok(Some(frame))
}

/// A frame with a GPU-tiled modifier, read back through EGL as RGBA.
fn imported_pipewire_frame(
    data: &spa::buffer::Data,
    format: spa::param::video::VideoInfoRaw,
    crop_bounds: Option<CropBounds>,
    importer: &mut linux_dmabuf_import::DmaBufImporter,
    scratch: &mut Vec<u8>,
) -> anyhow::Result<Option<ffmpeg::frame::Video>> {
    if data
        .chunk()
        .flags()
        .contains(spa::buffer::ChunkFlags::CORRUPTED)
    {
        return Ok(None);
    }
    let fourcc = linux_dmabuf_import::drm_fourcc(format.format()).ok_or_else(|| {
        anyhow!(
            "Unsupported tiled PipeWire screen capture format: {:?}",
            format.format()
        )
    })?;
    let size = format.size();
    let (width, height) = (size.width as usize, size.height as usize);
    if width == 0 || height == 0 {
        bail!("PipeWire screen capture stream did not provide frame dimensions");
    }
    let stride = u32::try_from(data.chunk().stride())
        .map_err(|_| anyhow!("PipeWire screen capture frame used a negative stride"))?;
    scratch.resize(width * height * 4, 0);
    importer.read_rgba(
        data.fd(),
        fourcc,
        format.modifier(),
        size.width,
        size.height,
        data.chunk().offset(),
        stride,
        scratch,
    )?;
    let (crop_x, crop_y, crop_width, crop_height) = pipewire_crop(width, height, crop_bounds)?;
    let mut frame = ffmpeg::frame::Video::new(
        ffmpeg::format::Pixel::RGBA,
        crop_width as u32,
        crop_height as u32,
    );
    let target_stride = frame.stride(0);
    let row_bytes = crop_width * 4;
    for y in 0..crop_height {
        let source = ((crop_y + y) * width + crop_x) * 4;
        frame.data_mut(0)[y * target_stride..y * target_stride + row_bytes]
            .copy_from_slice(&scratch[source..source + row_bytes]);
    }
    Ok(Some(frame))
}

fn pipewire_crop(
    source_width: usize,
    source_height: usize,
    crop_bounds: Option<CropBounds>,
) -> anyhow::Result<(usize, usize, usize, usize)> {
    let Some(crop_bounds) = crop_bounds else {
        return Ok((0, 0, source_width, source_height));
    };

    let crop_x = crop_bounds.position().x().max(0.0).floor() as usize;
    let crop_y = crop_bounds.position().y().max(0.0).floor() as usize;
    if crop_x >= source_width || crop_y >= source_height {
        bail!("Wayland capture crop is outside the PipeWire stream bounds");
    }

    let crop_width =
        (crop_bounds.size().width().max(1.0).floor() as usize).min(source_width - crop_x);
    let crop_height =
        (crop_bounds.size().height().max(1.0).floor() as usize).min(source_height - crop_y);

    Ok((crop_x, crop_y, crop_width, crop_height))
}

fn pipewire_pixel_format(
    format: spa::param::video::VideoFormat,
) -> Option<(ffmpeg::format::Pixel, usize)> {
    let pixel = if format == spa::param::video::VideoFormat::RGBx {
        ffmpeg::format::Pixel::RGBZ
    } else if format == spa::param::video::VideoFormat::BGRx {
        ffmpeg::format::Pixel::BGRZ
    } else if format == spa::param::video::VideoFormat::xRGB {
        ffmpeg::format::Pixel::ZRGB
    } else if format == spa::param::video::VideoFormat::xBGR {
        ffmpeg::format::Pixel::ZBGR
    } else if format == spa::param::video::VideoFormat::RGBA {
        ffmpeg::format::Pixel::RGBA
    } else if format == spa::param::video::VideoFormat::BGRA {
        ffmpeg::format::Pixel::BGRA
    } else if format == spa::param::video::VideoFormat::ARGB {
        ffmpeg::format::Pixel::ARGB
    } else if format == spa::param::video::VideoFormat::ABGR {
        ffmpeg::format::Pixel::ABGR
    } else if format == spa::param::video::VideoFormat::RGB {
        return Some((ffmpeg::format::Pixel::RGB24, 3));
    } else if format == spa::param::video::VideoFormat::BGR {
        return Some((ffmpeg::format::Pixel::BGR24, 3));
    } else {
        return None;
    };

    Some((pixel, 4))
}

fn pipewire_format_param(fps: u32) -> anyhow::Result<Vec<u8>> {
    let fps = fps.max(1);
    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRA,
            spa::param::video::VideoFormat::RGBx,
            spa::param::video::VideoFormat::RGBA,
            spa::param::video::VideoFormat::RGB,
            spa::param::video::VideoFormat::BGR
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            spa::utils::Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: fps, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction {
                num: 1000,
                denom: 1
            }
        )
    );

    Ok(spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|error| anyhow!("serialize PipeWire format parameter: {error:?}"))?
    .0
    .into_inner())
}

/// The offer for compositors that share only DMA-BUFs with a mandatory
/// modifier (niri 26.04): LINEAR, so the frames can be read on the CPU.
fn pipewire_dmabuf_format_param(fps: u32) -> anyhow::Result<Vec<u8>> {
    use spa::param::video::VideoFormat;
    pipewire_dmabuf_format_param_for(
        fps,
        &[
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
        ],
        &[linux_dmabuf_import::DRM_FORMAT_MOD_LINEAR as i64],
    )
}

/// A DMA-BUF offer for `formats` with `modifiers`. More than one modifier
/// lets the producer choose (DONT_FIXATE), as the PipeWire DMA-BUF protocol
/// asks.
fn pipewire_dmabuf_format_param_for(
    fps: u32,
    formats: &[spa::param::video::VideoFormat],
    modifiers: &[i64],
) -> anyhow::Result<Vec<u8>> {
    let fps = fps.max(1);
    let (Some(first_format), Some(first_modifier)) = (formats.first(), modifiers.first()) else {
        bail!("a DMA-BUF offer needs a format and a modifier");
    };
    let mut modifier_flags = spa::pod::PropertyFlags::MANDATORY;
    if modifiers.len() > 1 {
        modifier_flags = spa::pod::PropertyFlags::from_bits_retain(
            modifier_flags.bits() | spa::sys::SPA_POD_PROP_FLAG_DONT_FIXATE,
        );
    }
    let object = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::Property::new(
            spa::param::format::FormatProperties::VideoFormat.as_raw(),
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Id(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Enum {
                    default: spa::utils::Id(first_format.as_raw()),
                    alternatives: formats
                        .iter()
                        .map(|format| spa::utils::Id(format.as_raw()))
                        .collect(),
                },
            ))),
        ),
        spa::pod::Property {
            key: spa::param::format::FormatProperties::VideoModifier.as_raw(),
            flags: modifier_flags,
            value: spa::pod::Value::Choice(spa::pod::ChoiceValue::Long(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Enum {
                    default: *first_modifier,
                    alternatives: modifiers.to_vec(),
                },
            ))),
        },
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            spa::utils::Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: fps, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction {
                num: 1000,
                denom: 1
            }
        )
    );
    serialize_pod(object, "PipeWire DMA-BUF format parameter")
}

/// Offers for the GPU-tiled modifiers this machine can import, one per
/// format: what a compositor that cannot render LINEAR (niri on NVIDIA)
/// shares.
fn pipewire_imported_format_params(
    fps: u32,
    importer: &mut linux_dmabuf_import::DmaBufImporter,
) -> Vec<Vec<u8>> {
    use spa::param::video::VideoFormat;
    [VideoFormat::BGRx, VideoFormat::BGRA]
        .into_iter()
        .filter_map(|format| {
            let fourcc = linux_dmabuf_import::drm_fourcc(format)?;
            let modifiers = importer
                .modifiers(fourcc)
                .into_iter()
                .filter(|modifier| *modifier != linux_dmabuf_import::DRM_FORMAT_MOD_LINEAR)
                .map(|modifier| modifier as i64)
                .collect::<Vec<_>>();
            (!modifiers.is_empty())
                .then(|| pipewire_dmabuf_format_param_for(fps, &[format], &modifiers).ok())
                .flatten()
        })
        .collect()
}

pub struct SystemAudioSourceConfig {
    feed_lock: Arc<MicrophoneFeedLock>,
    device_name: String,
    monitor_route: Option<PactlMonitorRoute>,
    feed: OwnedSystemAudioFeed,
    ends_take_when_lost: bool,
}

impl SystemAudioSourceConfig {
    pub(crate) fn end_take_when_lost(mut self) -> Self {
        self.ends_take_when_lost = true;
        self
    }
}

pub struct SystemAudioSource {
    inner: crate::sources::Microphone,
    monitor_route: Option<PactlMonitorRoute>,
    feed: OwnedSystemAudioFeed,
}

struct OwnedSystemAudioFeed {
    actor: ActorRef<MicrophoneFeed>,
    build_scope: Option<crate::output_pipeline::PipelineBuildScope>,
    stopped: bool,
}

impl Drop for OwnedSystemAudioFeed {
    fn drop(&mut self) {
        if self.stopped {
            return;
        }
        self.actor.kill();
        if let Some(scope) = &self.build_scope
            && !scope.is_committed()
        {
            let feed = self.actor.clone();
            scope.spawn_cleanup(async move {
                feed.wait_for_stop().await;
                Ok(())
            });
        }
    }
}

impl Drop for SystemAudioSource {
    fn drop(&mut self) {
        drop(self.monitor_route.take());
    }
}

struct PactlMonitorRoute {
    monitor_source: String,
    monitor_source_index: u32,
    default_source: Option<String>,
    default_source_index: Option<u32>,
    source_output: u32,
    original_source: u32,
    previous_process_source_outputs: Vec<PactlSourceOutput>,
}

impl Drop for PactlMonitorRoute {
    fn drop(&mut self) {
        let restore = || -> anyhow::Result<()> {
            let outputs = current_process_source_outputs()?;
            let Some(output) = outputs
                .iter()
                .find(|output| output.id == self.source_output)
            else {
                return Ok(());
            };
            if output.source != self.monitor_source_index {
                return Ok(());
            }
            let destination = previous_source_destination(
                self.original_source,
                self.monitor_source_index,
                &self.monitor_source,
                self.default_source.as_deref(),
            );
            if destination != self.monitor_source_index.to_string() {
                move_pactl_source_output(self.source_output, &destination)?;
            }
            Ok(())
        };
        if let Err(error) = restore() {
            tracing::warn!(%error, "Could not restore the Linux system-audio input route");
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PulseInputRole {
    #[default]
    Microphone,
    SystemAudio,
}

mod alsa_input_backend {
    use anyhow::{Context as _, anyhow, bail, ensure};
    use std::ffi::{CStr, CString, c_char, c_int, c_void};

    #[link(name = "asound")]
    unsafe extern "C" {
        fn snd_config_update_ref(config: *mut *mut c_void) -> c_int;
        fn snd_config_unref(config: *mut c_void);
        fn snd_config_delete(config: *mut c_void) -> c_int;
        fn snd_config_search_definition(
            config: *mut c_void,
            base: *const c_char,
            name: *const c_char,
            result: *mut *mut c_void,
        ) -> c_int;
        fn snd_config_search(
            config: *mut c_void,
            key: *const c_char,
            result: *mut *mut c_void,
        ) -> c_int;
        fn snd_config_get_string(config: *const c_void, result: *mut *const c_char) -> c_int;
        #[cfg(test)]
        fn snd_config_load_string(
            config: *mut *mut c_void,
            text: *const c_char,
            size: usize,
        ) -> c_int;
    }

    struct Config {
        raw: *mut c_void,
        shared: bool,
    }

    impl Drop for Config {
        fn drop(&mut self) {
            unsafe {
                if self.shared {
                    snd_config_unref(self.raw);
                } else {
                    let _ = snd_config_delete(self.raw);
                }
            }
        }
    }

    fn definition(root: *mut c_void, base: &CStr, name: &CStr) -> anyhow::Result<Config> {
        let mut raw = std::ptr::null_mut();
        let status =
            unsafe { snd_config_search_definition(root, base.as_ptr(), name.as_ptr(), &mut raw) };
        ensure!(
            status >= 0 && !raw.is_null(),
            "Could not resolve ALSA input configuration {name:?}: {status}"
        );
        Ok(Config { raw, shared: false })
    }

    fn child(config: *mut c_void, key: &CStr) -> Option<*mut c_void> {
        let mut raw = std::ptr::null_mut();
        let status = unsafe { snd_config_search(config, key.as_ptr(), &mut raw) };
        (status >= 0 && !raw.is_null()).then_some(raw)
    }

    fn string(config: *mut c_void) -> Option<CString> {
        let mut value = std::ptr::null();
        let status = unsafe { snd_config_get_string(config, &mut value) };
        if status < 0 || value.is_null() {
            return None;
        }
        Some(unsafe { CStr::from_ptr(value) }.to_owned())
    }

    /// Where an ALSA device's capture (or playback) chain ends.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum CaptureBackend {
        /// The PulseAudio ALSA plugin (PulseAudio or PipeWire's pulse server).
        Pulse,
        /// A sound card opened directly, which a running sound server cannot share.
        Hardware,
        /// Any other plugin: PipeWire's own ALSA plugin, JACK, a file, a null device.
        Other,
    }

    fn nested_pcm(
        root: *mut c_void,
        node: *mut c_void,
        key: &CStr,
        side: &CStr,
        depth: usize,
    ) -> anyhow::Result<CaptureBackend> {
        let node = child(node, key).context("ALSA input slave is missing")?;
        let named = string(node)
            .map(|name| definition(root, c"pcm_slave", &name))
            .transpose()?;
        let slave = named.as_ref().map_or(node, |config| config.raw);
        let pcm = child(slave, c"pcm").context("ALSA input slave PCM is missing")?;
        node_capture_backend(root, pcm, side, depth + 1)
    }

    /// `side` is the `asym` branch to follow: `capture` or `playback`.
    fn node_capture_backend(
        root: *mut c_void,
        node: *mut c_void,
        side: &CStr,
        depth: usize,
    ) -> anyhow::Result<CaptureBackend> {
        ensure!(
            depth < 32,
            "ALSA input configuration exceeds the alias depth limit"
        );
        if let Some(name) = string(node) {
            let resolved = definition(root, c"pcm", &name)?;
            return node_capture_backend(root, resolved.raw, side, depth + 1);
        }
        let kind = child(node, c"type")
            .and_then(string)
            .context("ALSA input plugin type is missing")?;
        match kind.as_bytes() {
            b"pulse" => Ok(CaptureBackend::Pulse),
            b"hw" => Ok(CaptureBackend::Hardware),
            b"asym" => nested_pcm(root, node, side, side, depth),
            b"file" if child(node, c"infile").is_some() => Ok(CaptureBackend::Other),
            b"plug" | b"rate" | b"route" | b"linear" | b"lfloat" | b"copy" | b"softvol"
            | b"dsnoop" | b"dmix" | b"mmap_emul" | b"file" => {
                nested_pcm(root, node, c"slave", side, depth)
            }
            _ if child(node, c"slave").is_some() => nested_pcm(root, node, c"slave", side, depth),
            b"multi" => {
                bail!("ALSA input has multiple backends; cannot identify a single Pulse route")
            }
            _ => Ok(CaptureBackend::Other),
        }
    }

    pub(super) fn capture_backend(device_name: &str) -> anyhow::Result<CaptureBackend> {
        backend(device_name, c"capture")
    }

    pub(super) fn playback_backend(device_name: &str) -> anyhow::Result<CaptureBackend> {
        backend(device_name, c"playback")
    }

    fn backend(device_name: &str, side: &CStr) -> anyhow::Result<CaptureBackend> {
        let name = CString::new(device_name).context("Invalid ALSA input name")?;
        let mut raw = std::ptr::null_mut();
        let status = unsafe { snd_config_update_ref(&mut raw) };
        if status < 0 || raw.is_null() {
            return Err(anyhow!("Could not read ALSA input configuration: {status}"));
        }
        let root = Config { raw, shared: true };
        let input = definition(root.raw, c"pcm", &name)?;
        node_capture_backend(root.raw, input.raw, side, 0)
    }

    pub(super) fn uses_pulse(device_name: &str) -> anyhow::Result<bool> {
        capture_backend(device_name).map(|backend| backend == CaptureBackend::Pulse)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn configured_input_uses_pulse(text: &str) -> anyhow::Result<bool> {
            configured_capture_backend(text).map(|backend| backend == CaptureBackend::Pulse)
        }

        fn configured_capture_backend(text: &str) -> anyhow::Result<CaptureBackend> {
            let text = CString::new(text)?;
            let mut raw = std::ptr::null_mut();
            let status =
                unsafe { snd_config_load_string(&mut raw, text.as_ptr(), text.as_bytes().len()) };
            ensure!(
                status >= 0 && !raw.is_null(),
                "ALSA test configuration failed: {status}"
            );
            let root = Config { raw, shared: false };
            let input = definition(root.raw, c"pcm", c"default")?;
            node_capture_backend(root.raw, input.raw, c"capture", 0)
        }

        fn configured_playback_backend(text: &str) -> anyhow::Result<CaptureBackend> {
            let text = CString::new(text)?;
            let mut raw = std::ptr::null_mut();
            let status =
                unsafe { snd_config_load_string(&mut raw, text.as_ptr(), text.as_bytes().len()) };
            ensure!(
                status >= 0 && !raw.is_null(),
                "ALSA test configuration failed: {status}"
            );
            let root = Config { raw, shared: false };
            let output = definition(root.raw, c"pcm", c"default")?;
            node_capture_backend(root.raw, output.raw, c"playback", 0)
        }

        #[test]
        fn playback_follows_the_playback_branch_and_dmix() {
            for (config, expected) in [
                (
                    "pcm.default { type asym playback.pcm { type dmix ipc_key 1 slave.pcm { type hw card 0 } } capture.pcm { type pulse } }",
                    CaptureBackend::Hardware,
                ),
                (
                    "pcm.default { type asym playback.pcm { type pulse } capture.pcm { type hw card 0 } }",
                    CaptureBackend::Pulse,
                ),
                (
                    "pcm.default { type plug slave.pcm { type pipewire } }",
                    CaptureBackend::Other,
                ),
            ] {
                assert_eq!(
                    configured_playback_backend(config).unwrap(),
                    expected,
                    "{config}"
                );
            }
        }

        #[test]
        fn sound_cards_are_told_apart_from_sound_server_plugins() {
            for (config, expected) in [
                ("pcm.default { type hw card 0 }", CaptureBackend::Hardware),
                (
                    "pcm.default { type asym playback.pcm { type pulse } capture.pcm { type dsnoop ipc_key 1 slave.pcm { type hw card 0 } } }",
                    CaptureBackend::Hardware,
                ),
                (
                    "pcm.default { type plug slave.pcm card0 }\npcm.card0 { type hw card 0 }",
                    CaptureBackend::Hardware,
                ),
                ("pcm.default { type pipewire }", CaptureBackend::Other),
                (
                    "pcm.default { type plug slave.pcm { type pipewire } }",
                    CaptureBackend::Other,
                ),
                ("pcm.default { type jack }", CaptureBackend::Other),
                ("pcm.default { type null }", CaptureBackend::Other),
                ("pcm.default { type pulse }", CaptureBackend::Pulse),
            ] {
                assert_eq!(
                    configured_capture_backend(config).unwrap(),
                    expected,
                    "{config}"
                );
            }
        }

        #[test]
        fn direct_default_is_not_mistaken_for_pulse() {
            assert!(!configured_input_uses_pulse("pcm.default { type hw card 0 }").unwrap());
            assert!(!configured_input_uses_pulse("pcm.default { type custom_hardware }").unwrap());
        }

        #[test]
        fn pulse_default_aliases_and_plug_chains_are_detected() {
            assert!(
                configured_input_uses_pulse(
                    "pcm.default pulse_input\npcm.pulse_input { type pulse }"
                )
                .unwrap()
            );
            assert!(configured_input_uses_pulse("pcm.default { type plug slave.pcm inner }\npcm.inner { type rate slave.pcm { type pulse } }").unwrap());
        }

        #[test]
        fn asymmetric_default_checks_capture_instead_of_playback() {
            assert!(!configured_input_uses_pulse("pcm.default { type asym playback.pcm { type pulse } capture.pcm { type hw card 0 } }").unwrap());
            assert!(configured_input_uses_pulse("pcm.default { type asym playback.pcm { type hw card 0 } capture.pcm { type pulse } }").unwrap());
        }

        #[test]
        fn named_slaves_and_file_inputs_keep_their_capture_backend() {
            assert!(configured_input_uses_pulse("pcm.default { type plug slave captured }\npcm_slave.captured { pcm { type pulse } }").unwrap());
            assert!(!configured_input_uses_pulse("pcm.default { type plug slave.pcm { type file infile synthetic.raw slave.pcm { type null } } }").unwrap());
        }

        #[test]
        fn malformed_or_ambiguous_inputs_do_not_claim_a_pulse_route() {
            for wrapper in [
                "plug",
                "rate",
                "route",
                "linear",
                "lfloat",
                "copy",
                "softvol",
                "dsnoop",
                "mmap_emul",
                "file",
            ] {
                assert!(
                    configured_input_uses_pulse(&format!("pcm.default {{ type {wrapper} }}"))
                        .is_err()
                );
            }
            assert!(configured_input_uses_pulse("pcm.default { type multi }").is_err());
        }
    }
}

pub(crate) struct PulseInputRoute {
    source: String,
    source_index: u32,
    previous_outputs: Vec<PactlSourceOutput>,
}

impl PulseInputRoute {
    pub(crate) fn prepare(device_name: &str, role: PulseInputRole) -> anyhow::Result<Option<Self>> {
        if !uses_default_pulse_input(device_name) {
            return Ok(None);
        }
        let default_source = pactl_default_source();
        if default_source.is_none() && role == PulseInputRole::Microphone {
            return Ok(None);
        }
        if !alsa_input_backend::uses_pulse(device_name)? {
            anyhow::ensure!(
                role != PulseInputRole::SystemAudio,
                "The selected ALSA input is not a Pulse system-audio monitor"
            );
            return Ok(None);
        }
        let default_sink = pactl_default_sink();
        let sources = Command::new("pactl")
            .args(["list", "short", "sources"])
            .output()
            .context("inspect the default PulseAudio/PipeWire input")?;
        if !sources.status.success() {
            anyhow::ensure!(
                role != PulseInputRole::SystemAudio,
                "Could not inspect Linux system-audio monitor sources"
            );
            return Ok(None);
        }
        let Some((source_index, source)) = pulse_input_route_destination(
            &String::from_utf8_lossy(&sources.stdout),
            role,
            default_source.as_deref(),
            default_sink.as_deref(),
        ) else {
            anyhow::ensure!(
                role != PulseInputRole::SystemAudio,
                "No Linux system-audio monitor source is available"
            );
            return Ok(None);
        };
        Ok(Some(Self {
            source,
            source_index,
            previous_outputs: current_process_source_outputs()?,
        }))
    }

    pub(crate) fn apply(
        self,
        input_callback_observed: &AtomicBool,
        cancel: &CancellationToken,
    ) -> anyhow::Result<u32> {
        let output = wait_for_started_source_output(
            &self.previous_outputs,
            input_callback_observed,
            cancel,
            current_process_source_outputs,
        )?;
        if output.source != self.source_index {
            // Pulse remembers the generic ALSA application's last route, including speaker capture.
            move_pactl_source_output(output.id, &self.source)?;
        }
        Ok(output.id)
    }
}

fn pulse_input_route_destination(
    sources: &str,
    role: PulseInputRole,
    default_source: Option<&str>,
    default_sink: Option<&str>,
) -> Option<(u32, String)> {
    match role {
        PulseInputRole::Microphone => {
            let source = default_source?;
            Some((pactl_source_index(sources, source)?, source.to_string()))
        }
        PulseInputRole::SystemAudio => sources
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let index = fields.next()?.parse::<u32>().ok()?;
                let name = fields.next()?;
                let rank = pactl_monitor_preference(name, default_sink)?;
                Some((rank, name.to_ascii_lowercase(), index, name.to_string()))
            })
            .min()
            .map(|(_, _, index, name)| (index, name)),
    }
}

fn wait_for_started_source_output(
    previous_outputs: &[PactlSourceOutput],
    input_callback_observed: &AtomicBool,
    cancel: &CancellationToken,
    mut current_outputs: impl FnMut() -> anyhow::Result<Vec<PactlSourceOutput>>,
) -> anyhow::Result<PactlSourceOutput> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(3) {
        anyhow::ensure!(
            !cancel.is_cancelled(),
            "Linux input route confirmation cancelled"
        );
        let has_captured_audio = input_callback_observed.load(Ordering::Acquire);
        let outputs = current_outputs()?;
        if let Some(id) =
            started_input_source_output(previous_outputs, &outputs, has_captured_audio)?
        {
            return outputs
                .into_iter()
                .find(|output| output.id == id)
                .ok_or_else(|| anyhow!("The started PulseAudio/PipeWire input disappeared"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("The PulseAudio/PipeWire input did not start delivering audio within three seconds")
}

fn started_input_source_output(
    previous: &[PactlSourceOutput],
    current: &[PactlSourceOutput],
    input_callback_observed: bool,
) -> anyhow::Result<Option<u32>> {
    if !input_callback_observed
        || !current
            .iter()
            .any(|output| !previous.iter().any(|previous| previous.id == output.id))
    {
        return Ok(None);
    }
    newly_created_source_output(previous, current).map(Some)
}

fn uses_default_pulse_input(device_name: &str) -> bool {
    device_name.eq_ignore_ascii_case("default") || device_name.eq_ignore_ascii_case("pulse")
}

/// How system audio learns its Pulse source-output before the stream is
/// reported ready.
///
/// `PulseInputRoute` is only built for the `default` and `pulse` device
/// names. A monitor that cpal already lists by name never takes that path,
/// but its samples are still held until a later source-output check. That
/// check has to be running before startup waits for a released sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemAudioStartupAttach {
    FollowPreparedRoute,
    WatchDirectOutput,
}

/// `direct_through_pulse`: a named input whose ALSA chain ends in the Pulse
/// plugin. A loopback or "Stereo Mix" opened straight from the card has no
/// Pulse stream to watch, and the server cannot move it onto a microphone,
/// so it records as it always did.
pub(crate) fn system_audio_startup_attach(
    role: PulseInputRole,
    prepared_route: bool,
    direct_through_pulse: bool,
) -> Option<SystemAudioStartupAttach> {
    if role != PulseInputRole::SystemAudio {
        return None;
    }
    if prepared_route {
        Some(SystemAudioStartupAttach::FollowPreparedRoute)
    } else if direct_through_pulse {
        Some(SystemAudioStartupAttach::WatchDirectOutput)
    } else {
        None
    }
}

pub(crate) fn input_runs_through_pulse(device_name: &str) -> bool {
    alsa_input_backend::capture_backend(device_name)
        .is_ok_and(|backend| backend == alsa_input_backend::CaptureBackend::Pulse)
}

pub(crate) struct PendingSystemAudioOutput {
    previous: Vec<PactlSourceOutput>,
}

impl PendingSystemAudioOutput {
    pub(crate) fn snapshot() -> anyhow::Result<Self> {
        Ok(Self {
            previous: current_process_source_outputs()?,
        })
    }

    pub(crate) fn started_output(
        self,
        input_callback_observed: &AtomicBool,
        cancel: &CancellationToken,
    ) -> anyhow::Result<u32> {
        wait_for_started_source_output(
            &self.previous,
            input_callback_observed,
            cancel,
            current_process_source_outputs,
        )
        .map(|output| output.id)
    }
}

/// The ALSA input to open for the microphone the user selected, when it is
/// not the selection itself.
///
/// Without a sound-server override of ALSA "default" (Arch without
/// pipewire-alsa, for example) "default" opens the sound card directly. A
/// running PipeWire or PulseAudio cannot then use that card's capture
/// device, so Cap's own system-audio stream stalls and other apps lose the
/// microphone. The server's default source records the same microphone
/// without holding the card.
pub(crate) fn microphone_input_device(label: &str) -> Option<String> {
    use alsa_input_backend::capture_backend;

    routes_default_microphone_through_server(
        label,
        || capture_backend("default").ok(),
        || capture_backend("pulse").ok(),
        pactl_default_source,
    )
    .then(|| "pulse".to_string())
}

/// The ALSA output Cap plays its own sounds through when ALSA "default"
/// playback is the bare sound card and a sound server runs. Opening the card
/// would take the speakers from the server, which silences other apps and the
/// server's monitor that Cap records system audio from.
pub fn sound_server_output() -> Option<&'static str> {
    use alsa_input_backend::{CaptureBackend, playback_backend};

    (playback_backend("default").ok()? == CaptureBackend::Hardware
        && playback_backend("pulse").ok()? == CaptureBackend::Pulse
        && pactl_default_sink().is_some())
    .then_some("pulse")
}

fn routes_default_microphone_through_server(
    label: &str,
    default_backend: impl FnOnce() -> Option<alsa_input_backend::CaptureBackend>,
    pulse_backend: impl FnOnce() -> Option<alsa_input_backend::CaptureBackend>,
    default_source: impl FnOnce() -> Option<String>,
) -> bool {
    use alsa_input_backend::CaptureBackend;

    label.eq_ignore_ascii_case("default")
        && default_backend() == Some(CaptureBackend::Hardware)
        && pulse_backend() == Some(CaptureBackend::Pulse)
        && default_source().is_some_and(|source| !source.ends_with(".monitor"))
}

impl AudioSource for SystemAudioSource {
    type Config = SystemAudioSourceConfig;

    fn setup(
        config: Self::Config,
        tx: mpsc::Sender<AudioFrame>,
        ctx: &mut SetupCtx,
    ) -> impl std::future::Future<Output = anyhow::Result<Self>> + Send + 'static
    where
        Self: Sized,
    {
        let device_name = config.device_name.clone();
        let loss = if config.ends_take_when_lost {
            crate::sources::microphone::LinuxSourceLoss::EndThisTrack
        } else {
            crate::sources::microphone::LinuxSourceLoss::FailRecording
        };
        let setup = crate::sources::Microphone::setup_with_channels(
            config.feed_lock,
            tx,
            ctx,
            X11Capture::audio_info().channels,
            None,
            loss,
        );
        async move {
            let inner = setup
                .await
                .with_context(|| format!("set up Linux system audio source '{device_name}'"))?;

            if let Some(route) = config.monitor_route.as_ref() {
                apply_pactl_monitor_route(route)?;
            }

            Ok(Self {
                inner,
                monitor_route: config.monitor_route,
                feed: config.feed,
            })
        }
    }

    fn audio_info(&self) -> AudioInfo {
        self.inner.audio_info()
    }

    async fn finish_capture(&mut self) {
        self.inner.finish_capture().await;
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        drop(self.monitor_route.take());
        // Stop waits until held samples have been handed to the muxer.
        // Killing the feed first drops that flush on a dead actor.
        self.inner.stop().await?;
        self.feed.actor.kill();
        self.feed.actor.wait_for_stop().await;
        self.feed.stopped = true;
        Ok(())
    }
}

pub async fn create_system_audio_source_config() -> anyhow::Result<SystemAudioSourceConfig> {
    let (error_tx, _error_rx) = flume::bounded(16);
    let feed = MicrophoneFeed::spawn(MicrophoneFeed::new_system_audio(error_tx));
    let owned_feed = OwnedSystemAudioFeed {
        actor: feed.clone(),
        build_scope: crate::output_pipeline::PipelineBuildScope::current(),
        stopped: false,
    };
    let (device_name, monitor_route) = retry_system_audio_connection(
        || async {
            let selected = select_system_audio_monitor()?;
            let device_name = selected.device_name.clone();
            feed.ask(microphone::SetInput {
                label: device_name.clone(),
                settings: None,
            })
            .await
            .map_err(|e| anyhow!("Failed to set Linux system audio input: {e}"))?
            .await
            .with_context(|| {
                format!("Linux system audio input '{device_name}' failed to connect")
            })?;

            tokio::time::sleep(Duration::from_millis(100)).await;

            let route = selected.into_monitor_route()?;
            if let Some(route) = route.as_ref() {
                apply_pactl_monitor_route(route)?;
            }
            let routed_at = cap_timestamp::Timestamps::now();
            let (sender, receiver) = flume::bounded(1);
            feed.ask(microphone::AddSender(sender.clone()))
                .await
                .map_err(|e| anyhow!("Failed to observe Linux system audio startup: {e}"))?;
            let ready = wait_for_audio_after_route(
                receiver.stream().map(|samples| samples.timestamp),
                routed_at,
            )
            .await;
            feed.ask(microphone::RemoveSender(sender))
                .await
                .map_err(|e| {
                    anyhow!("Failed to detach the Linux system audio startup observer: {e}")
                })?;
            ready?;
            Ok((device_name, route))
        },
        || async {
            feed.ask(microphone::RemoveInput)
                .await
                .map_err(|e| anyhow!("Failed to close the unrouted Linux system audio input: {e}"))
        },
    )
    .await?;

    let lock = feed
        .ask(microphone::Lock)
        .await
        .map_err(|e| anyhow!("Failed to lock Linux system audio input: {e}"))?;

    Ok(SystemAudioSourceConfig {
        feed_lock: Arc::new(lock),
        device_name,
        monitor_route,
        feed: owned_feed,
        ends_take_when_lost: false,
    })
}

async fn wait_for_audio_after_route(
    timestamps: impl Stream<Item = Timestamp>,
    routed_at: cap_timestamp::Timestamps,
) -> anyhow::Result<()> {
    futures::pin_mut!(timestamps);
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(timestamp) = timestamps.next().await {
            if timestamp.checked_duration_since(routed_at).is_some() {
                return Ok(());
            }
        }
        bail!("Linux system audio input closed before delivering routed audio")
    })
    .await
    .context("Linux system audio input did not resume after routing within three seconds")?
}

async fn retry_system_audio_connection<T, ConnectFuture, DisconnectFuture>(
    mut connect: impl FnMut() -> ConnectFuture,
    mut disconnect: impl FnMut() -> DisconnectFuture,
) -> anyhow::Result<T>
where
    ConnectFuture: std::future::Future<Output = anyhow::Result<T>>,
    DisconnectFuture: std::future::Future<Output = anyhow::Result<()>>,
{
    let mut remaining_retries = 2;
    loop {
        match connect().await {
            Ok(input) => return Ok(input),
            Err(error) => {
                disconnect().await?;
                if remaining_retries == 0 {
                    return Err(error)
                        .context("Linux system audio could not reach the output monitor");
                }
                remaining_retries -= 1;
                tracing::warn!(%error, remaining_retries, "Reconnecting the Linux system-audio input after routing failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

struct SelectedSystemAudioInput {
    device_name: String,
    monitor_source: Option<String>,
    monitor_source_index: Option<u32>,
    default_source: Option<String>,
    default_source_index: Option<u32>,
    previous_process_source_outputs: Vec<PactlSourceOutput>,
}

impl SelectedSystemAudioInput {
    fn into_monitor_route(self) -> anyhow::Result<Option<PactlMonitorRoute>> {
        let Some(monitor_source) = self.monitor_source else {
            return Ok(None);
        };
        let current_source_outputs = current_process_source_outputs()?;
        let source_output = newly_created_source_output(
            &self.previous_process_source_outputs,
            &current_source_outputs,
        )?;
        let original_source = current_source_outputs
            .iter()
            .find(|output| output.id == source_output)
            .ok_or_else(|| anyhow!("PulseAudio/PipeWire system-audio stream disappeared"))?
            .source;

        Ok(Some(PactlMonitorRoute {
            monitor_source,
            monitor_source_index: self.monitor_source_index.ok_or_else(|| {
                anyhow!("PulseAudio/PipeWire monitor source has no routing index")
            })?,
            default_source: self.default_source,
            default_source_index: self.default_source_index,
            source_output,
            original_source,
            previous_process_source_outputs: self.previous_process_source_outputs,
        }))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PactlSourceOutput {
    id: u32,
    source: u32,
}

fn apply_pactl_monitor_route(route: &PactlMonitorRoute) -> anyhow::Result<()> {
    let mut current_source_outputs = current_process_source_outputs()?;
    let current_system_source = current_source_outputs
        .iter()
        .find(|source_output| source_output.id == route.source_output)
        .ok_or_else(|| anyhow!("PulseAudio/PipeWire system-audio stream is no longer active"))?;

    if source_output_needs_move(
        current_system_source.source,
        Some(route.monitor_source_index),
    ) {
        move_pactl_source_output(route.source_output, &route.monitor_source)?;
        current_source_outputs = current_process_source_outputs()?;
    }

    for previous_output in &route.previous_process_source_outputs {
        if let Some(current_output) = current_source_outputs
            .iter()
            .find(|current_output| current_output.id == previous_output.id)
        {
            let destination = previous_source_destination(
                previous_output.source,
                route.monitor_source_index,
                &route.monitor_source,
                route.default_source.as_deref(),
            );
            let destination_index = if destination == previous_output.source.to_string() {
                Some(previous_output.source)
            } else {
                route.default_source_index
            };

            if source_output_needs_move(current_output.source, destination_index) {
                move_pactl_source_output(previous_output.id, &destination)?;
            }
        }
    }

    Ok(())
}

fn source_output_needs_move(current_source: u32, target_source: Option<u32>) -> bool {
    target_source != Some(current_source)
}

fn select_system_audio_monitor() -> anyhow::Result<SelectedSystemAudioInput> {
    // The last device list's names: listing again here opens every device,
    // which takes a bare-card default from the sound server as recording starts.
    let available = crate::feeds::microphone::listed_input_names();

    if let Some(name) = preferred_system_audio_device(&available, false) {
        return Ok(SelectedSystemAudioInput {
            device_name: name.to_string(),
            monitor_source: None,
            monitor_source_index: None,
            default_source: None,
            default_source_index: None,
            previous_process_source_outputs: Vec::new(),
        });
    }

    if let Some(selected) = select_pactl_monitor_source(&available)? {
        return Ok(selected);
    }

    if let Some(name) = preferred_system_audio_device(&available, true) {
        return Ok(SelectedSystemAudioInput {
            device_name: name.to_string(),
            monitor_source: None,
            monitor_source_index: None,
            default_source: None,
            default_source_index: None,
            previous_process_source_outputs: Vec::new(),
        });
    }

    Err(anyhow!(
        "No PulseAudio/PipeWire monitor input was found for Linux system audio. \
        Available input devices: {available:?}. Select a monitor source with --mic, or enable a monitor source in your audio server."
    ))
}

fn preferred_system_audio_device(
    available_devices: &[String],
    include_ambiguous: bool,
) -> Option<&str> {
    available_devices
        .iter()
        .filter_map(|name| {
            let rank = system_audio_device_rank(name)?;
            (include_ambiguous || rank < 2).then_some((rank, name.as_str()))
        })
        .min_by(|(left_rank, left_name), (right_rank, right_name)| {
            left_rank.cmp(right_rank).then_with(|| {
                left_name
                    .to_ascii_lowercase()
                    .cmp(&right_name.to_ascii_lowercase())
            })
        })
        .map(|(_, name)| name)
}

fn system_audio_device_rank(name: &str) -> Option<u8> {
    let name = name.to_ascii_lowercase();
    if name.contains("monitor") {
        Some(0)
    } else if name.contains("what u hear") || name.contains("stereo mix") {
        Some(1)
    } else if name.contains("loopback") || (name.contains("output") && name.contains("sink")) {
        Some(2)
    } else {
        None
    }
}

fn select_pactl_monitor_source(
    available_devices: &[String],
) -> anyhow::Result<Option<SelectedSystemAudioInput>> {
    let output = match Command::new("pactl")
        .args(["list", "short", "sources"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(anyhow!(
                "Linux system audio capture needs `pactl` to discover monitor sources, \
                but it was not found on PATH. Install it with `apt install pulseaudio-utils`, \
                `dnf install pulseaudio-utils`, or `pacman -S libpulse`, then try again. \
                Available input devices: {available_devices:?}."
            ));
        }
        _ => return Ok(None),
    };

    let Some(device_name) = pulse_cpal_device_name(available_devices) else {
        return Ok(None);
    };

    let sources = String::from_utf8_lossy(&output.stdout);
    let default_sink = pactl_default_sink();
    let mut monitor_sources = sources
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let index = fields.next()?.parse::<u32>().ok()?;
            let name = fields.next()?;

            pactl_monitor_preference(name, default_sink.as_deref())
                .map(|rank| (rank, name.to_string(), index))
        })
        .collect::<Vec<_>>();
    monitor_sources.sort_by_key(|(rank, name, _)| (*rank, name.to_ascii_lowercase()));

    let Some((_, source, source_index)) = monitor_sources.into_iter().next() else {
        return Ok(None);
    };

    let previous_process_source_outputs = current_process_source_outputs()?;
    let default_source = pactl_default_source();
    let default_source_index = default_source
        .as_deref()
        .and_then(|source| pactl_source_index(&sources, source));

    Ok(Some(SelectedSystemAudioInput {
        device_name,
        monitor_source: Some(source),
        monitor_source_index: Some(source_index),
        default_source,
        default_source_index,
        previous_process_source_outputs,
    }))
}

fn pactl_source_index(sources: &str, name: &str) -> Option<u32> {
    sources.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let index = fields.next()?.parse::<u32>().ok()?;

        (fields.next()? == name).then_some(index)
    })
}

fn previous_source_destination(
    previous_source: u32,
    monitor_source: u32,
    monitor_name: &str,
    default_source: Option<&str>,
) -> String {
    if previous_source == monitor_source
        && let Some(default_source) = default_source
        && default_source != monitor_name
    {
        default_source.to_string()
    } else {
        previous_source.to_string()
    }
}

fn current_process_source_outputs() -> anyhow::Result<Vec<PactlSourceOutput>> {
    let output = Command::new("pactl")
        .args(["-f", "json", "list", "source-outputs"])
        .output()
        .context("list PulseAudio/PipeWire source outputs")?;

    if !output.status.success() {
        bail!("Could not inspect PulseAudio/PipeWire source outputs for isolated system audio");
    }

    let outputs: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout)
        .context("parse PulseAudio/PipeWire source outputs")?;
    process_source_output_ids(&outputs, &std::process::id().to_string())
}

fn process_source_output_ids(
    outputs: &[serde_json::Value],
    process_id: &str,
) -> anyhow::Result<Vec<PactlSourceOutput>> {
    outputs
        .iter()
        .filter(|output| {
            output["properties"]["application.process.id"]
                .as_str()
                .is_some_and(|id| id == process_id)
        })
        .map(|output| {
            let id = output["index"]
                .as_u64()
                .and_then(|index| u32::try_from(index).ok())
                .ok_or_else(|| anyhow!("PulseAudio/PipeWire source output has an invalid index"))?;
            let source = output["source"]
                .as_u64()
                .and_then(|source| u32::try_from(source).ok())
                .ok_or_else(|| {
                    anyhow!("PulseAudio/PipeWire source output has an invalid source")
                })?;

            Ok(PactlSourceOutput { id, source })
        })
        .collect()
}

fn newly_created_source_output(
    previous: &[PactlSourceOutput],
    current: &[PactlSourceOutput],
) -> anyhow::Result<u32> {
    let mut created = current
        .iter()
        .filter(|source_output| {
            !previous
                .iter()
                .any(|previous_output| previous_output.id == source_output.id)
        })
        .map(|source_output| source_output.id);

    match (created.next(), created.next()) {
        (Some(source_output), None) => Ok(source_output),
        (None, _) => bail!("Could not identify the PulseAudio/PipeWire system-audio stream"),
        (Some(_), Some(_)) => {
            bail!("Multiple PulseAudio/PipeWire system-audio streams started simultaneously")
        }
    }
}

fn move_pactl_source_output(source_output: u32, source: &str) -> anyhow::Result<()> {
    let source_index = match source.parse::<u32>() {
        Ok(index) => index,
        Err(_) => {
            let sources = Command::new("pactl")
                .args(["list", "short", "sources"])
                .output()
                .context("resolve PulseAudio/PipeWire routing destination")?;
            if !sources.status.success() {
                bail!("Could not inspect PulseAudio/PipeWire routing destinations");
            }
            pactl_source_index(&String::from_utf8_lossy(&sources.stdout), source).ok_or_else(
                || anyhow!("PulseAudio/PipeWire routing destination '{source}' disappeared"),
            )?
        }
    };
    let status = Command::new("pactl")
        .args(["move-source-output", &source_output.to_string(), source])
        .status()
        .context("move PulseAudio/PipeWire system-audio stream")?;

    if !status.success() {
        bail!(
            "Could not route PulseAudio/PipeWire system-audio stream {source_output} to '{source}'"
        );
    }

    for _ in 0..10 {
        if source_output_route_matches(
            &current_process_source_outputs()?,
            source_output,
            source_index,
        )? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!(
        "PulseAudio/PipeWire acknowledged routing stream {source_output} to '{source}', but the input did not change"
    )
}

fn source_output_route_matches(
    outputs: &[PactlSourceOutput],
    source_output: u32,
    source_index: u32,
) -> anyhow::Result<bool> {
    outputs
        .iter()
        .find(|output| output.id == source_output)
        .map(|output| output.source == source_index)
        .ok_or_else(|| {
            anyhow!("PulseAudio/PipeWire stream {source_output} disappeared while routing")
        })
}

fn pulse_cpal_device_name(available_devices: &[String]) -> Option<String> {
    available_devices
        .iter()
        .find(|name| name.eq_ignore_ascii_case("pulse"))
        .or_else(|| {
            available_devices
                .iter()
                .find(|name| name.to_ascii_lowercase().contains("pulse"))
        })
        .or_else(|| {
            available_devices
                .iter()
                .find(|name| name.eq_ignore_ascii_case("default"))
        })
        .cloned()
}

fn pactl_monitor_rank(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".monitor") {
        Some(0)
    } else if lower.contains("monitor") {
        Some(1)
    } else {
        None
    }
}

fn pactl_monitor_preference(name: &str, default_sink: Option<&str>) -> Option<(u8, u8)> {
    let rank = pactl_monitor_rank(name)?;
    let is_default_sink = default_sink.is_some_and(|sink| {
        name.strip_suffix(".monitor")
            .is_some_and(|monitor_sink| monitor_sink == sink)
    });

    Some((u8::from(!is_default_sink), rank))
}

// PipeWire and Pulse rescue a capture when its monitor disappears by moving
// the stream onto the default source. That source is the microphone, and the
// stream keeps delivering samples, so the device-loss path never sees an
// error. Only a `<sink>.monitor` name is still system audio.
fn output_monitor_source_name(name: &str) -> bool {
    name.strip_suffix(".monitor")
        .is_some_and(|sink| !sink.is_empty())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemAudioRoutePlan {
    Keep,
    Reattach,
    Lost,
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SystemAudioCaptureRoute {
    pub stream_id: u32,
    pub source_output: u32,
}

fn plan_system_audio_route(
    source_output_id: u32,
    outputs: &[(u32, u32)],
    sources_short: &str,
    monitor_name: Option<&str>,
) -> SystemAudioRoutePlan {
    let Some((_, source_index)) = outputs
        .iter()
        .copied()
        .find(|(id, _)| *id == source_output_id)
    else {
        return SystemAudioRoutePlan::Ignore;
    };
    let Some(name) = pactl_source_name(sources_short, source_index) else {
        return SystemAudioRoutePlan::Ignore;
    };
    if output_monitor_source_name(name) {
        return SystemAudioRoutePlan::Keep;
    }
    if monitor_name.is_some_and(output_monitor_source_name) {
        SystemAudioRoutePlan::Reattach
    } else {
        SystemAudioRoutePlan::Lost
    }
}

fn pactl_source_name(sources: &str, index: u32) -> Option<&str> {
    sources.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let found = fields.next()?.parse::<u32>().ok()?;
        let name = fields.next()?;
        (found == index).then_some(name)
    })
}

fn current_output_monitor_name(sources: &str) -> Option<String> {
    pulse_input_route_destination(
        sources,
        PulseInputRole::SystemAudio,
        None,
        pactl_default_sink().as_deref(),
    )
    .map(|(_, name)| name)
    .filter(|name| output_monitor_source_name(name))
}

fn inspect_system_audio_source_output(
    source_output: u32,
) -> (SystemAudioRoutePlan, Option<String>) {
    let Ok(outputs) = current_process_source_outputs() else {
        return (SystemAudioRoutePlan::Ignore, None);
    };
    let Ok(output) = Command::new("pactl")
        .args(["list", "short", "sources"])
        .output()
    else {
        return (SystemAudioRoutePlan::Ignore, None);
    };
    if !output.status.success() {
        return (SystemAudioRoutePlan::Ignore, None);
    }
    let sources = String::from_utf8_lossy(&output.stdout);
    let monitor = current_output_monitor_name(&sources);
    let pairs = outputs
        .iter()
        .map(|item| (item.id, item.source))
        .collect::<Vec<_>>();
    let plan = plan_system_audio_route(source_output, &pairs, &sources, monitor.as_deref());
    (plan, monitor)
}

// Samples stay here until a later source read still sees a sink monitor.
// `unsafe_cutoff` is the latest instant that was not a proven monitor, so
// audio captured at or before it is dropped even when the callback arrives
// late. `proven_until` is only the last successful check: a chunk captured
// before that check, but after `unsafe_cutoff`, stays queued for the next
// check instead of being discarded. A non-monitor read drops every sample
// not yet released, including audio captured on the monitor just before the
// move. Releasing that audio would write the microphone into the system track.
pub(crate) const SYSTEM_AUDIO_STAGING_HOLD: Duration = Duration::from_secs(2);
const SYSTEM_AUDIO_STAGING_LIMIT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemAudioRouteCheck {
    OnMonitor { check_started: Instant },
    NotOnMonitor { observed_at: Instant },
}

struct StagedSystemAudio<T> {
    captured_at: Instant,
    value: T,
}

pub(crate) struct SystemAudioStaging<T> {
    pending: std::collections::VecDeque<StagedSystemAudio<T>>,
    proven_until: Option<Instant>,
    unsafe_cutoff: Option<Instant>,
    max_hold: Duration,
}

impl<T> SystemAudioStaging<T> {
    pub(crate) fn new(max_hold: Duration) -> Self {
        Self {
            pending: std::collections::VecDeque::new(),
            proven_until: None,
            unsafe_cutoff: None,
            max_hold,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
        self.proven_until = None;
        self.unsafe_cutoff = None;
    }

    fn mark_unsafe(&mut self, at: Instant) {
        let cutoff = self
            .unsafe_cutoff
            .map(|existing| existing.max(at))
            .unwrap_or(at);
        self.unsafe_cutoff = Some(cutoff);
        self.pending.retain(|chunk| chunk.captured_at > cutoff);
        self.proven_until = None;
    }

    /// `at` is the instant the capture was placed on a monitor. Samples
    /// captured at or before that instant are not released by a later check.
    pub(crate) fn note_attached(&mut self, at: Instant) {
        self.mark_unsafe(at);
        self.proven_until = Some(at);
    }

    pub(crate) fn push(&mut self, captured_at: Instant, value: T) -> bool {
        if self
            .unsafe_cutoff
            .is_some_and(|cutoff| captured_at <= cutoff)
        {
            return false;
        }
        self.pending
            .push_back(StagedSystemAudio { captured_at, value });
        self.trim();
        true
    }

    fn trim(&mut self) {
        while self.pending.len() > SYSTEM_AUDIO_STAGING_LIMIT || self.held_too_long() {
            let Some(index) = self.oldest_index() else {
                break;
            };
            self.pending.remove(index);
        }
    }

    fn oldest_index(&self) -> Option<usize> {
        self.pending
            .iter()
            .enumerate()
            .min_by_key(|(_, chunk)| chunk.captured_at)
            .map(|(index, _)| index)
    }

    fn held_too_long(&self) -> bool {
        let Some(oldest) = self.pending.iter().map(|chunk| chunk.captured_at).min() else {
            return false;
        };
        let Some(newest) = self.pending.iter().map(|chunk| chunk.captured_at).max() else {
            return false;
        };
        newest.saturating_duration_since(oldest) > self.max_hold
    }

    pub(crate) fn observe(&mut self, check: SystemAudioRouteCheck) -> Vec<T> {
        match check {
            SystemAudioRouteCheck::NotOnMonitor { observed_at } => {
                self.mark_unsafe(observed_at);
                Vec::new()
            }
            SystemAudioRouteCheck::OnMonitor { check_started } => {
                let Some(proven_until) = self.proven_until else {
                    self.mark_unsafe(check_started);
                    self.proven_until = Some(check_started);
                    return Vec::new();
                };
                if check_started < proven_until {
                    return Vec::new();
                }
                let cutoff = self.unsafe_cutoff;
                let mut released = Vec::new();
                let mut kept = std::collections::VecDeque::new();
                while let Some(chunk) = self.pending.pop_front() {
                    if cutoff.is_some_and(|cutoff| chunk.captured_at <= cutoff) {
                        continue;
                    }
                    if chunk.captured_at <= check_started {
                        released.push(chunk.value);
                    } else {
                        kept.push_back(chunk);
                    }
                }
                self.pending = kept;
                self.proven_until = Some(check_started);
                released
            }
        }
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

pub(crate) const SYSTEM_AUDIO_ROUTE_POLL: Duration = Duration::from_millis(20);
// Running `pactl` for every proof cost about a core between Cap and the sound
// server. A quiet `pactl subscribe` is the proof instead: any route change
// arrives there as an event, so audio older than this margin before a quiet
// tick is released, and only events (plus a slow recheck) run `pactl list`.
const SYSTEM_AUDIO_EVENT_MARGIN: Duration = Duration::from_millis(50);
const SYSTEM_AUDIO_ROUTE_RECHECK: Duration = Duration::from_secs(2);
const SYSTEM_AUDIO_SUBSCRIBE_RESTART: Duration = Duration::from_millis(200);
const SYSTEM_AUDIO_SUBSCRIBE_BACKOFF_MAX: Duration = Duration::from_secs(2);

/// How long to wait after `pactl subscribe` closes, and the next backoff.
/// A closed subscription makes `recv_timeout` return immediately, so the
/// wait is what keeps the inspection from spinning. A live subscription is
/// polled sooner than this floor, so held audio is confirmed before the
/// capture loop treats the gap as a stall.
pub(crate) fn route_watch_after_disconnect(backoff: Duration) -> (Duration, Duration) {
    let wait = backoff.max(SYSTEM_AUDIO_SUBSCRIBE_RESTART);
    let next = wait
        .saturating_mul(2)
        .min(SYSTEM_AUDIO_SUBSCRIBE_BACKOFF_MAX);
    (wait, next)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemAudioWatch {
    Checked {
        plan: SystemAudioRoutePlan,
        check_started: Instant,
    },
    Reattached {
        at: Instant,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteWatchStep {
    Inspect,
    QuietProof,
    Wait,
}

pub(crate) fn route_watch_step(
    event_pending: bool,
    since_inspection: Option<Duration>,
    announced: Option<SystemAudioRoutePlan>,
) -> RouteWatchStep {
    if event_pending || since_inspection.is_none_or(|since| since >= SYSTEM_AUDIO_ROUTE_RECHECK) {
        RouteWatchStep::Inspect
    } else if announced == Some(SystemAudioRoutePlan::Keep) {
        RouteWatchStep::QuietProof
    } else {
        RouteWatchStep::Wait
    }
}

/// Whether a `pactl subscribe` line can mean the system-audio capture moved:
/// a capture stream, source, sink, card or default changed. Other apps'
/// playback streams and clients change constantly and are ignored.
pub(crate) fn route_event_is_relevant(line: &str) -> bool {
    let Some((_, target)) = line.split_once(" on ") else {
        return !line.trim().is_empty();
    };
    let kind = target.split(" #").next().unwrap_or(target).trim();
    matches!(
        kind,
        "source-output" | "source" | "sink" | "card" | "server"
    )
}

fn wait_for_route_poll(cancel: &CancellationToken, wait: Duration) {
    let deadline = Instant::now() + wait;
    while !cancel.is_cancelled() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

fn spawn_route_subscribe() -> (std::sync::mpsc::Receiver<()>, Option<std::process::Child>) {
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let mut child = Command::new("pactl")
        .arg("subscribe")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok();
    if let Some(stdout) = child.as_mut().and_then(|child| child.stdout.take()) {
        let _ = std::thread::Builder::new()
            .name("system-audio-subscribe".into())
            .spawn(move || {
                use std::io::BufRead;
                let mut reader = std::io::BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if route_event_is_relevant(&line) && wake_tx.send(()).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
    }
    (wake_rx, child)
}

fn stop_route_subscribe(child: &mut Option<std::process::Child>) {
    if let Some(mut child) = child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub(crate) fn watch_system_audio_route(
    cancel: CancellationToken,
    route: Arc<std::sync::Mutex<Option<SystemAudioCaptureRoute>>>,
    mut on_watch: impl FnMut(u32, SystemAudioWatch),
) {
    let (mut wake_rx, mut subscribe) = spawn_route_subscribe();
    let mut announced = None;
    let mut backoff = SYSTEM_AUDIO_SUBSCRIBE_RESTART;
    let mut event_pending = true;
    let mut last_inspection: Option<Instant> = None;
    while !cancel.is_cancelled() {
        let current = route.lock().unwrap().as_ref().copied();
        if current.is_some() && !event_pending && wake_rx.try_recv().is_ok() {
            event_pending = true;
        }
        let step = route_watch_step(
            event_pending,
            last_inspection.map(|at| at.elapsed()),
            announced,
        );
        if let Some(current) = current
            && step == RouteWatchStep::QuietProof
        {
            if let Some(check_started) = Instant::now().checked_sub(SYSTEM_AUDIO_EVENT_MARGIN) {
                on_watch(
                    current.stream_id,
                    SystemAudioWatch::Checked {
                        plan: SystemAudioRoutePlan::Keep,
                        check_started,
                    },
                );
            }
        } else if let Some(current) = current
            && step == RouteWatchStep::Inspect
            && !cancel.is_cancelled()
        {
            event_pending = false;
            let check_started = Instant::now();
            last_inspection = Some(check_started);
            let (plan, monitor) = inspect_system_audio_source_output(current.source_output);
            let resolved = match plan {
                SystemAudioRoutePlan::Reattach => {
                    on_watch(
                        current.stream_id,
                        SystemAudioWatch::Checked {
                            plan: SystemAudioRoutePlan::Reattach,
                            check_started,
                        },
                    );
                    match monitor {
                        Some(monitor) => {
                            match move_pactl_source_output(current.source_output, &monitor) {
                                Ok(()) => {
                                    let at = Instant::now();
                                    on_watch(
                                        current.stream_id,
                                        SystemAudioWatch::Reattached { at },
                                    );
                                    SystemAudioRoutePlan::Keep
                                }
                                Err(error) => {
                                    if announced != Some(SystemAudioRoutePlan::Lost) {
                                        tracing::warn!(
                                            %error,
                                            "Could not move system audio back onto an output monitor"
                                        );
                                    }
                                    on_watch(
                                        current.stream_id,
                                        SystemAudioWatch::Checked {
                                            plan: SystemAudioRoutePlan::Lost,
                                            check_started,
                                        },
                                    );
                                    SystemAudioRoutePlan::Lost
                                }
                            }
                        }
                        None => {
                            on_watch(
                                current.stream_id,
                                SystemAudioWatch::Checked {
                                    plan: SystemAudioRoutePlan::Lost,
                                    check_started,
                                },
                            );
                            SystemAudioRoutePlan::Lost
                        }
                    }
                }
                other => {
                    on_watch(
                        current.stream_id,
                        SystemAudioWatch::Checked {
                            plan: other,
                            check_started,
                        },
                    );
                    other
                }
            };
            if announced != Some(resolved) {
                match resolved {
                    SystemAudioRoutePlan::Lost => tracing::warn!(
                        source_output = current.source_output,
                        "System audio capture is not on an output monitor"
                    ),
                    SystemAudioRoutePlan::Keep
                        if matches!(
                            announced,
                            Some(SystemAudioRoutePlan::Lost | SystemAudioRoutePlan::Reattach)
                        ) =>
                    {
                        tracing::info!("System audio capture is back on an output monitor");
                    }
                    _ => {}
                }
                announced = Some(resolved);
            }
        }
        if cancel.is_cancelled() {
            break;
        }
        match wake_rx.recv_timeout(SYSTEM_AUDIO_ROUTE_POLL) {
            Ok(()) => {
                event_pending = true;
                backoff = SYSTEM_AUDIO_SUBSCRIBE_RESTART;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                backoff = SYSTEM_AUDIO_SUBSCRIBE_RESTART;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // Without a subscription nothing proves the route between
                // checks, so every pass after a restart inspects.
                event_pending = true;
                let (wait, next) = route_watch_after_disconnect(backoff);
                backoff = next;
                stop_route_subscribe(&mut subscribe);
                wait_for_route_poll(&cancel, wait);
                if cancel.is_cancelled() {
                    break;
                }
                (wake_rx, subscribe) = spawn_route_subscribe();
            }
        }
    }

    stop_route_subscribe(&mut subscribe);
}

pub(crate) fn system_audio_output_is_monitor(source_output: u32) -> bool {
    matches!(
        inspect_system_audio_source_output(source_output).0,
        SystemAudioRoutePlan::Keep
    )
}

fn pactl_default_sink() -> Option<String> {
    pactl_default_device("get-default-sink")
}

fn pactl_default_source() -> Option<String> {
    pactl_default_device("get-default-source")
}

/// Whether the sound server still has a microphone for "default" to record.
/// Once its only input is gone it reports no source, PipeWire's null source
/// or a monitor. Without a server answering, ALSA's default is all there is
/// and counts as present.
pub(crate) fn default_microphone_present() -> bool {
    default_source_is_a_microphone(pactl_default_source().as_deref())
}

fn default_source_is_a_microphone(source: Option<&str>) -> bool {
    source.is_none_or(|source| {
        !(source.starts_with('@')
            || source.starts_with("auto_null")
            || source.ends_with(".monitor"))
    })
}

fn pactl_default_device(command: &str) -> Option<String> {
    let output = Command::new("pactl").arg(command).output().ok()?;

    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|sink| !sink.is_empty())
}

fn capture_x11(
    video_info: VideoInfo,
    input_config: X11InputConfig,
    mut video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
) -> anyhow::Result<()> {
    let mut grabber = X11Grabber::new(&input_config)?;
    grabber.output = video_info;
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(input_config.fps.max(1)));
    let started = Instant::now();
    let mut next_capture = Instant::now();
    let mut sent = 0u64;
    let mut dropped = 0u64;

    while !stop_token.is_cancelled() {
        let mut frame = match grabber.grab() {
            Ok(frame) => frame,
            Err(error) if input_config.window_id.is_some() => return Err(error),
            Err(error) => {
                // X11 servers can transiently fail GetImage (e.g. while the
                // root geometry changes). Log, back off one interval, retry.
                tracing::warn!(error = %error, "X11 frame capture failed");
                std::thread::sleep(frame_interval);
                continue;
            }
        };
        frame.set_pts(Some(started.elapsed().as_micros() as i64));

        let timestamp = Timestamp::Instant(Instant::now());
        match send_with_stall_budget_futures(
            &mut video_tx,
            FFmpegVideoFrame {
                inner: frame,
                timestamp,
            },
            "linux-screen-video",
            &health_tx,
        ) {
            StallSendOutcome::Sent => sent += 1,
            StallSendOutcome::StalledAndDropped { .. } => dropped += 1,
            StallSendOutcome::Disconnected => return Ok(()),
        }

        // Pace to the requested framerate without accumulating drift, while
        // staying responsive to stop requests (wake at most once per interval).
        next_capture += frame_interval;
        let now = Instant::now();
        if next_capture > now {
            std::thread::sleep((next_capture - now).min(frame_interval));
        } else {
            next_capture = now;
        }
    }

    tracing::info!(
        sent,
        dropped,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "Linux X11 capture stopped"
    );

    Ok(())
}

/// Native X11 screen capture via the (pure-Rust) `x11rb` protocol client.
///
/// This replaces FFmpeg's `x11grab` libavdevice input, which the bundled
/// FFmpeg (spacedrive native-deps) is built without. Capturing with `x11rb`
/// keeps us off any system FFmpeg/libavdevice and adds no new runtime
/// shared-library dependency (`x11rb` speaks the X11 protocol over a socket).
// `pub` only so the x11-capture-benchmark example and x11_shm_capture tests can
// drive it; not a supported API.
#[doc(hidden)]
pub struct X11Grabber {
    conn: Arc<RustConnection>,
    root: x11rb::protocol::xproto::Window,
    window: Option<X11WindowCapture>,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    source_pixel: ffmpeg::format::Pixel,
    bits_per_pixel: u8,
    scanline_pad: u8,
    backend: GrabBackend,
    output: VideoInfo,
    scaler: Option<FrameScaler>,
    show_cursor: bool,
    force_shm_row_copy: bool,
}

enum GrabBackend {
    Shm(ShmPool),
    GetImage,
}

/// In-flight SHM frames keep their mapping. Past this many outstanding
/// frames, capture copies into an owned ffmpeg buffer instead of attaching
/// another segment.
#[doc(hidden)]
pub const X11_SHM_PUBLISH_SLOTS: usize = 4;

/// Matches `AV_INPUT_BUFFER_PADDING_SIZE`. Consumers such as swscale may
/// overread a plane by this many bytes.
const SHM_PLANE_PADDING: usize = 64;

struct ShmPool {
    conn: Arc<RustConnection>,
    slots: Vec<ShmSegment>,
    scratch: Option<ShmSegment>,
    logged_copy_fallback: bool,
}

impl ShmPool {
    fn new(conn: Arc<RustConnection>, segment: ShmSegment) -> Self {
        Self {
            conn,
            slots: vec![segment],
            scratch: None,
            logged_copy_fallback: false,
        }
    }

    fn segment_size(image_bytes: usize) -> anyhow::Result<usize> {
        image_bytes
            .checked_add(SHM_PLANE_PADDING)
            .context("X11 shared-memory size overflowed")
    }

    fn read_frame(
        &mut self,
        drawable: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        image_bytes: usize,
        format: ffmpeg::format::Pixel,
        force_copy: bool,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        let required = Self::segment_size(image_bytes)?;
        self.slots.retain(|slot| slot.len() == required);

        if let Some(index) = self.slots.iter_mut().position(|slot| slot.is_exclusive()) {
            return self
                .publish_or_copy_slot(index, drawable, x, y, width, height, format, force_copy);
        }

        if !force_copy && self.slots.len() < X11_SHM_PUBLISH_SLOTS {
            self.slots.push(
                ShmSegment::new(&self.conn, required)
                    .context("allocate X11 shared-memory frame")?,
            );
            let index = self.slots.len() - 1;
            return self
                .publish_or_copy_slot(index, drawable, x, y, width, height, format, force_copy);
        }

        self.copy_from_scratch(drawable, x, y, width, height, required, format, force_copy)
    }

    fn publish_or_copy_slot(
        &mut self,
        index: usize,
        drawable: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        format: ffmpeg::format::Pixel,
        force_copy: bool,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        let segment = &mut self.slots[index];
        let written = segment
            .get_image(drawable, x, y, width, height)
            .context("read X11 shared-memory image")?
            .len();
        segment.zero_tail(written);
        let width_px = usize::from(width);
        let height_px = usize::from(height);
        if !force_copy
            && let Some(linesize) = shm_plane_linesize(written, width_px, height_px, segment.len())
            && let Ok(frame) =
                publish_shm_frame(segment.share_mapping(), linesize, width, height, format)
        {
            return Ok(frame);
        }

        let mut frame = ffmpeg::frame::Video::new(format, u32::from(width), u32::from(height));
        copy_image_rows(
            &self.slots[index].bytes()[..written],
            width_px,
            height_px,
            &mut frame,
        )?;
        Ok(frame)
    }

    fn copy_from_scratch(
        &mut self,
        drawable: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        required: usize,
        format: ffmpeg::format::Pixel,
        force_copy: bool,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        if !force_copy && !self.logged_copy_fallback {
            self.logged_copy_fallback = true;
            tracing::debug!(
                slots = self.slots.len(),
                "X11 SHM frames are still referenced; copying this frame out of shared memory"
            );
        }
        if self
            .scratch
            .as_ref()
            .is_none_or(|segment| segment.len() != required)
        {
            self.scratch = Some(
                ShmSegment::new(&self.conn, required)
                    .context("allocate X11 shared-memory scratch")?,
            );
        }
        let scratch = self
            .scratch
            .as_mut()
            .context("X11 shared-memory scratch missing")?;
        let written = scratch
            .get_image(drawable, x, y, width, height)
            .context("read X11 shared-memory image")?
            .len();
        scratch.zero_tail(written);
        let mut frame = ffmpeg::frame::Video::new(format, u32::from(width), u32::from(height));
        copy_image_rows(
            &scratch.bytes()[..written],
            usize::from(width),
            usize::from(height),
            &mut frame,
        )?;
        Ok(frame)
    }

    fn publish_idle(
        &mut self,
        width: u16,
        height: u16,
        image_bytes: usize,
        format: ffmpeg::format::Pixel,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        let required = Self::segment_size(image_bytes)?;
        let Some(index) = self
            .slots
            .iter_mut()
            .position(|slot| slot.len() == required && slot.is_exclusive())
        else {
            bail!("no idle X11 shared-memory segment to publish");
        };
        let segment = &self.slots[index];
        let linesize = shm_plane_linesize(
            image_bytes,
            usize::from(width),
            usize::from(height),
            segment.len(),
        )
        .context("X11 shared-memory layout is not publishable")?;
        publish_shm_frame(segment.share_mapping(), linesize, width, height, format)
    }
}

struct X11WindowCapture {
    id: u32,
    pixmap: u32,
    border_width: u16,
}

impl X11Grabber {
    pub fn new(config: &X11InputConfig) -> anyhow::Result<Self> {
        Self::with_shm(config, true)
    }

    pub fn with_shm(config: &X11InputConfig, allow_shm: bool) -> anyhow::Result<Self> {
        ffmpeg::init().context("initialize FFmpeg")?;

        let (conn, screen_num) = x11rb::connect(Some(config.display_name.as_str()))
            .with_context(|| format!("connect to X11 display {}", config.display_name))?;

        let setup = conn.setup();
        let screen = setup
            .roots
            .get(screen_num)
            .ok_or_else(|| anyhow!("X11 screen {screen_num} not found"))?;
        let root = screen.root;
        let visual_id = match config.window_id {
            Some(id) => {
                if id == root || id == 0 {
                    bail!("X11 window capture requires a non-root window");
                }
                conn.get_window_attributes(id)
                    .context("request X11 window attributes")?
                    .reply()
                    .context("read X11 window attributes")?
                    .visual
            }
            None => screen.root_visual,
        };

        let (depth, visual) = screen
            .allowed_depths
            .iter()
            .find_map(|depth| {
                depth
                    .visuals
                    .iter()
                    .find(|visual| visual.visual_id == visual_id)
                    .map(|visual| (depth.depth, visual))
            })
            .ok_or_else(|| anyhow!("X11 visual {visual_id} not found"))?;

        let (bits_per_pixel, scanline_pad) = setup
            .pixmap_formats
            .iter()
            .find(|format| format.depth == depth)
            .map(|format| (format.bits_per_pixel, format.scanline_pad))
            .ok_or_else(|| anyhow!("X11 pixmap format for depth {depth} not found"))?;

        let source_pixel = x11_source_pixel(
            setup.image_byte_order == ImageOrder::MSB_FIRST,
            bits_per_pixel,
            visual.red_mask,
            visual.green_mask,
            visual.blue_mask,
        )?;

        let x = i16::try_from(config.x)
            .map_err(|_| anyhow!("X11 capture x offset {} out of range", config.x))?;
        let y = i16::try_from(config.y)
            .map_err(|_| anyhow!("X11 capture y offset {} out of range", config.y))?;
        let width = u16::try_from(config.width)
            .map_err(|_| anyhow!("X11 capture width {} out of range", config.width))?;
        let height = u16::try_from(config.height)
            .map_err(|_| anyhow!("X11 capture height {} out of range", config.height))?;
        if width == 0 || height == 0 {
            bail!("X11 capture size must be non-zero");
        }

        // xfixes is needed to fetch the cursor image; only probe it when asked
        // to draw the cursor, and degrade gracefully if it is unavailable.
        let show_cursor = config.show_cursor && {
            use x11rb::protocol::xfixes::ConnectionExt as _;
            conn.xfixes_query_version(5, 0)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some()
        };

        let output = VideoInfo::from_raw_ffmpeg(
            ffmpeg::format::Pixel::BGRZ,
            u32::from(width),
            u32::from(height),
            config.fps.max(1),
        );

        let window = if let Some(id) = config.window_id {
            let version = conn
                .composite_query_version(0, 4)
                .context("XComposite is required for isolated window capture")?
                .reply()
                .context("query XComposite version")?;
            if version.major_version == 0 && version.minor_version < 2 {
                bail!("XComposite 0.2 or later is required for isolated window capture");
            }
            conn.change_window_attributes(
                id,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
            )?
            .check()?;
            conn.composite_redirect_window(id, Redirect::AUTOMATIC)
                .context("redirect X11 window for isolated capture")?
                .check()
                .context("enable isolated X11 window capture")?;
            Some(X11WindowCapture {
                id,
                pixmap: 0,
                border_width: 0,
            })
        } else {
            None
        };

        let mut grabber = Self {
            conn: Arc::new(conn),
            root,
            window,
            x,
            y,
            width,
            height,
            source_pixel,
            bits_per_pixel,
            scanline_pad,
            backend: GrabBackend::GetImage,
            output,
            scaler: None,
            show_cursor,
            force_shm_row_copy: false,
        };
        grabber.refresh_window_pixmap()?;
        grabber.backend = grabber.initial_backend(allow_shm);
        Ok(grabber)
    }

    fn initial_backend(&self, allow_shm: bool) -> GrabBackend {
        if !allow_shm {
            tracing::info!("X11 MIT-SHM capture disabled by caller");
            return GrabBackend::GetImage;
        }
        if linux_shm::shm_disabled_by_env() {
            tracing::info!(
                "X11 MIT-SHM capture disabled by {}",
                linux_shm::DISABLE_SHM_ENV
            );
            return GrabBackend::GetImage;
        }
        match self.create_shm_segment() {
            Ok(segment) => {
                tracing::info!(bytes = segment.len(), "X11 capture using MIT-SHM");
                GrabBackend::Shm(ShmPool::new(Arc::clone(&self.conn), segment))
            }
            Err(error) => {
                tracing::info!(error = %format!("{error:#}"), "X11 MIT-SHM unavailable, using GetImage");
                GrabBackend::GetImage
            }
        }
    }

    fn create_shm_segment(&self) -> anyhow::Result<ShmSegment> {
        if self.bits_per_pixel != 32 {
            bail!(
                "MIT-SHM capture requires 32bpp, server uses {}",
                self.bits_per_pixel
            );
        }
        linux_shm::query_shm_support(&self.conn)?;
        ShmSegment::new(&self.conn, ShmPool::segment_size(self.shm_image_size()?)?)
    }

    fn shm_image_size(&self) -> anyhow::Result<usize> {
        linux_shm::image_size(
            self.width,
            self.height,
            self.bits_per_pixel,
            self.scanline_pad,
        )
        .ok_or_else(|| {
            anyhow!(
                "invalid X11 image layout: {}x{} at {}bpp, pad {}",
                self.width,
                self.height,
                self.bits_per_pixel,
                self.scanline_pad
            )
        })
    }

    pub fn uses_shm(&self) -> bool {
        matches!(self.backend, GrabBackend::Shm(_))
    }

    #[doc(hidden)]
    pub fn force_shm_row_copy(&mut self, force: bool) {
        self.force_shm_row_copy = force;
    }

    #[doc(hidden)]
    pub fn set_output_size(&mut self, width: u32, height: u32) {
        self.output.width = width;
        self.output.height = height;
    }

    #[doc(hidden)]
    pub fn publish_idle_shm_frame(&mut self) -> anyhow::Result<ffmpeg::frame::Video> {
        let image_bytes = self.shm_image_size()?;
        let width = self.width;
        let height = self.height;
        let format = self.source_pixel;
        let GrabBackend::Shm(pool) = &mut self.backend else {
            bail!("X11 MIT-SHM backend is not active");
        };
        pool.publish_idle(width, height, image_bytes, format)
    }

    fn refresh_window_pixmap(&mut self) -> anyhow::Result<()> {
        let Some(window) = self.window.as_mut() else {
            return Ok(());
        };
        let mut storage_changed = false;
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::UnmapNotify(event) if event.window == window.id => {
                    bail!("Selected X11 window was unmapped");
                }
                Event::DestroyNotify(event) if event.window == window.id => {
                    bail!("Selected X11 window was closed");
                }
                Event::ConfigureNotify(event) if event.window == window.id => {
                    storage_changed = true
                }
                Event::ReparentNotify(event) if event.window == window.id => storage_changed = true,
                Event::MapNotify(event) if event.window == window.id => storage_changed = true,
                _ => {}
            }
        }
        let attributes = self
            .conn
            .get_window_attributes(window.id)?
            .reply()
            .context("selected X11 window is no longer available")?;
        if attributes.map_state != MapState::VIEWABLE {
            bail!("Selected X11 window is no longer viewable");
        }
        let geometry = self
            .conn
            .get_geometry(window.id)?
            .reply()
            .context("read selected X11 window geometry")?;
        if geometry.width == 0 || geometry.height == 0 {
            bail!("Selected X11 window has no content");
        }

        if storage_changed
            || window.pixmap == 0
            || self.width != geometry.width
            || self.height != geometry.height
            || window.border_width != geometry.border_width
        {
            let pixmap = self.conn.generate_id()?;
            self.conn
                .composite_name_window_pixmap(window.id, pixmap)?
                .check()
                .context("access isolated X11 window pixels")?;
            let previous = std::mem::replace(&mut window.pixmap, pixmap);
            if previous != 0 {
                self.conn.free_pixmap(previous)?.check()?;
            }
            self.width = geometry.width;
            self.height = geometry.height;
            window.border_width = geometry.border_width;
        }

        if self.show_cursor {
            let position = self
                .conn
                .translate_coordinates(window.id, self.root, 0, 0)?
                .reply()
                .context("locate selected X11 window cursor")?;
            self.x = position.dst_x;
            self.y = position.dst_y;
        }
        Ok(())
    }

    /// Capture one frame of the configured region as a BGRZ video frame.
    pub fn grab(&mut self) -> anyhow::Result<ffmpeg::frame::Video> {
        self.refresh_window_pixmap()?;
        let (drawable, x, y) = match &self.window {
            Some(window) => {
                let border = i16::try_from(window.border_width)
                    .context("X11 window border exceeds capture limits")?;
                (window.pixmap, border, border)
            }
            None => (self.root, self.x, self.y),
        };
        let source = if self.uses_shm() {
            match self.read_shm_frame(drawable, x, y) {
                Ok(frame) => frame,
                Err(shm_error) => {
                    // Only abandon MIT-SHM once GetImage succeeds on the same frame;
                    // if both fail the cause is the drawable/region, not SHM.
                    let mut source = self.allocate_source_frame();
                    self.read_get_image(drawable, x, y, &mut source)?;
                    tracing::warn!(
                        error = %format!("{shm_error:#}"),
                        "X11 MIT-SHM capture failed, switching to GetImage"
                    );
                    self.backend = GrabBackend::GetImage;
                    source
                }
            }
        } else {
            let mut source = self.allocate_source_frame();
            self.read_get_image(drawable, x, y, &mut source)?;
            source
        };

        let mut frame = prepare_pipewire_frame(source, &mut self.scaler, self.output)?;

        if self.show_cursor
            && let Err(error) = self.composite_cursor(&mut frame)
        {
            tracing::trace!(error = %error, "X11 cursor composite skipped");
        }

        Ok(frame)
    }

    fn allocate_source_frame(&self) -> ffmpeg::frame::Video {
        ffmpeg::frame::Video::new(
            self.source_pixel,
            u32::from(self.width),
            u32::from(self.height),
        )
    }

    fn read_shm_frame(
        &mut self,
        drawable: u32,
        x: i16,
        y: i16,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        let image_bytes = self.shm_image_size()?;
        let width = self.width;
        let height = self.height;
        let format = self.source_pixel;
        let force_copy = self.force_shm_row_copy;
        let GrabBackend::Shm(pool) = &mut self.backend else {
            bail!("X11 MIT-SHM backend is not active");
        };
        pool.read_frame(
            drawable,
            x,
            y,
            width,
            height,
            image_bytes,
            format,
            force_copy,
        )
    }

    fn read_get_image(
        &self,
        drawable: u32,
        x: i16,
        y: i16,
        dst: &mut ffmpeg::frame::Video,
    ) -> anyhow::Result<()> {
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                x,
                y,
                self.width,
                self.height,
                u32::MAX,
            )
            .context("request X11 image")?
            .reply()
            .context("read X11 image")?;
        copy_image_rows(
            &reply.data,
            usize::from(self.width),
            usize::from(self.height),
            dst,
        )
    }

    /// Alpha-blend the X11 cursor onto a BGRZ frame (mirrors x11grab's
    /// `draw_mouse`). xfixes returns premultiplied ARGB, so we composite with
    /// straight `src + dst * (1 - a)`.
    fn composite_cursor(&self, frame: &mut ffmpeg::frame::Video) -> anyhow::Result<()> {
        use x11rb::protocol::xfixes::ConnectionExt as _;

        let cursor = self
            .conn
            .xfixes_get_cursor_image()
            .context("request X11 cursor image")?
            .reply()
            .context("read X11 cursor image")?;

        if cursor.width == 0 || cursor.height == 0 {
            return Ok(());
        }
        if cursor.cursor_image.len() != usize::from(cursor.width) * usize::from(cursor.height) {
            return Ok(());
        }

        let scale_x = f64::from(frame.width()) / f64::from(self.width);
        let scale_y = f64::from(frame.height()) / f64::from(self.height);
        let cursor_width = (f64::from(cursor.width) * scale_x).ceil() as i32;
        let cursor_height = (f64::from(cursor.height) * scale_y).ceil() as i32;
        let origin_x = ((f64::from(cursor.x) - f64::from(cursor.xhot) - f64::from(self.x))
            * scale_x)
            .floor() as i32;
        let origin_y = ((f64::from(cursor.y) - f64::from(cursor.yhot) - f64::from(self.y))
            * scale_y)
            .floor() as i32;

        let frame_width = frame.width() as i32;
        let frame_height = frame.height() as i32;
        let stride = frame.stride(0);
        let buf = frame.data_mut(0);

        for cy in 0..cursor_height {
            let fy = origin_y + cy;
            if fy < 0 || fy >= frame_height {
                continue;
            }
            for cx in 0..cursor_width {
                let fx = origin_x + cx;
                if fx < 0 || fx >= frame_width {
                    continue;
                }
                let source_x =
                    ((f64::from(cx) / scale_x) as usize).min(usize::from(cursor.width) - 1);
                let source_y =
                    ((f64::from(cy) / scale_y) as usize).min(usize::from(cursor.height) - 1);
                let pixel = cursor.cursor_image[source_y * usize::from(cursor.width) + source_x];
                let alpha = (pixel >> 24) & 0xff;
                if alpha == 0 {
                    continue;
                }
                let inv = 255 - alpha;
                let src_b = pixel & 0xff;
                let src_g = (pixel >> 8) & 0xff;
                let src_r = (pixel >> 16) & 0xff;
                let idx = fy as usize * stride + fx as usize * 4;
                buf[idx] = (src_b + buf[idx] as u32 * inv / 255).min(255) as u8;
                buf[idx + 1] = (src_g + buf[idx + 1] as u32 * inv / 255).min(255) as u8;
                buf[idx + 2] = (src_r + buf[idx + 2] as u32 * inv / 255).min(255) as u8;
            }
        }

        Ok(())
    }
}

/// Linesize for a packed 32-bit SHM image, when the mapping has room for the
/// plane plus SIMD overread padding. `None` means the caller must copy.
fn shm_plane_linesize(
    written: usize,
    width: usize,
    height: usize,
    mapping_len: usize,
) -> Option<i32> {
    if height == 0 {
        return None;
    }
    let row_bytes = width.checked_mul(4)?;
    let stride = written / height;
    if stride < row_bytes {
        return None;
    }
    let plane = stride.checked_mul(height)?;
    if plane > written || plane > mapping_len {
        return None;
    }
    if mapping_len - plane < SHM_PLANE_PADDING {
        return None;
    }
    i32::try_from(stride).ok()
}

fn publish_shm_frame(
    mapping: SharedMapping,
    linesize: i32,
    width: u16,
    height: u16,
    format: ffmpeg::format::Pixel,
) -> anyhow::Result<ffmpeg::frame::Video> {
    let mut frame = ffmpeg::frame::Video::empty();
    frame.set_format(format);
    frame.set_width(u32::from(width));
    frame.set_height(u32::from(height));

    let data = mapping.as_ptr();
    let size = mapping.len();
    if data.is_null() || size == 0 {
        bail!("X11 shared-memory mapping is empty");
    }
    let plane = usize::try_from(linesize)
        .ok()
        .and_then(|stride| stride.checked_mul(usize::from(height)))
        .filter(|plane| *plane <= size)
        .context("X11 shared-memory plane does not fit the mapping")?;
    if plane == 0 {
        bail!("X11 shared-memory plane is empty");
    }

    let opaque = mapping.into_raw();
    // SAFETY: `data`/`size` describe the live SysV mapping owned by `opaque`.
    // The callback drops that owner when the last AVBufferRef is released, which
    // is after every consumer of this frame has finished. The buffer is writable
    // so cursor compositing can update pixels before the frame is shared further.
    let buffer = unsafe {
        ffmpeg::ffi::av_buffer_create(data, size, Some(release_shared_mapping), opaque, 0)
    };
    if buffer.is_null() {
        // SAFETY: `av_buffer_create` failed and did not take `opaque`.
        drop(unsafe { SharedMapping::from_raw(opaque) });
        bail!("failed to publish X11 shared-memory frame");
    }
    // SAFETY: `frame` came from `av_frame_alloc`. Plane 0 points into `buffer`,
    // whose free callback keeps the mapping mapped for the frame's lifetime.
    unsafe {
        let raw = frame.as_mut_ptr();
        (*raw).data[0] = data;
        (*raw).linesize[0] = linesize;
        (*raw).buf[0] = buffer;
        (*raw).extended_data = std::ptr::addr_of_mut!((*raw).data).cast();
    }
    Ok(frame)
}

unsafe extern "C" fn release_shared_mapping(opaque: *mut libc::c_void, _data: *mut u8) {
    if !opaque.is_null() {
        // SAFETY: `opaque` is the `SharedMapping::into_raw` pointer stored on the
        // AVBuffer and released exactly once.
        drop(unsafe { SharedMapping::from_raw(opaque) });
    }
}

#[doc(hidden)]
pub fn copy_x11_image_rows(
    data: &[u8],
    width: usize,
    height: usize,
    dst: &mut ffmpeg::frame::Video,
) -> anyhow::Result<()> {
    copy_image_rows(data, width, height, dst)
}

fn copy_image_rows(
    data: &[u8],
    width: usize,
    height: usize,
    dst: &mut ffmpeg::frame::Video,
) -> anyhow::Result<()> {
    let row_bytes = width * 4;
    let source_stride = data
        .len()
        .checked_div(height)
        .filter(|stride| *stride >= row_bytes)
        .ok_or_else(|| {
            anyhow!(
                "X11 image too small: {} bytes for {}x{}",
                data.len(),
                width,
                height
            )
        })?;

    let dst_stride = dst.stride(0);
    let copy = row_bytes.min(dst_stride);
    let dst_data = dst.data_mut(0);
    for row in 0..height {
        let src_start = row * source_stride;
        let dst_start = row * dst_stride;
        dst_data[dst_start..dst_start + copy].copy_from_slice(&data[src_start..src_start + copy]);
    }
    Ok(())
}

/// Map an X11 32-bit TrueColor visual (byte order + RGB masks) to the matching
/// packed FFmpeg pixel format. The overwhelmingly common desktop case
/// (depth 24/32, little-endian, BGRX) resolves to BGRZ.
fn x11_source_pixel(
    msb_first: bool,
    bits_per_pixel: u8,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
) -> anyhow::Result<ffmpeg::format::Pixel> {
    if bits_per_pixel != 32 {
        bail!("Unsupported X11 visual: {bits_per_pixel}bpp (expected a 32-bit TrueColor visual)");
    }

    // Address index (0 = lowest byte) that a colour channel occupies in memory.
    let address_index = |mask: u32| -> Option<usize> {
        let position = match mask {
            0x0000_00ff => 0,
            0x0000_ff00 => 1,
            0x00ff_0000 => 2,
            0xff00_0000 => 3,
            _ => return None,
        };
        Some(if msb_first { 3 - position } else { position })
    };

    let (Some(red), Some(green), Some(blue)) = (
        address_index(red_mask),
        address_index(green_mask),
        address_index(blue_mask),
    ) else {
        bail!(
            "Unsupported X11 visual masks: r={red_mask:#010x} g={green_mask:#010x} b={blue_mask:#010x}"
        );
    };

    Ok(match (blue, green, red) {
        (0, 1, 2) => ffmpeg::format::Pixel::BGRZ,
        (2, 1, 0) => ffmpeg::format::Pixel::RGBZ,
        (1, 2, 3) => ffmpeg::format::Pixel::ZBGR,
        (3, 2, 1) => ffmpeg::format::Pixel::ZRGB,
        _ => bail!("Unsupported X11 channel order: b={blue} g={green} r={red}"),
    })
}

#[cfg(test)]
mod system_audio_tests {
    use super::{
        OwnedSystemAudioFeed, PactlSourceOutput, PulseInputRole, RouteWatchStep,
        SystemAudioRouteCheck, SystemAudioRoutePlan, SystemAudioStaging, SystemAudioStartupAttach,
        newly_created_source_output, pactl_monitor_preference, pactl_source_index,
        plan_system_audio_route, preferred_system_audio_device, previous_source_destination,
        process_source_output_ids, pulse_input_route_destination, retry_system_audio_connection,
        route_event_is_relevant, route_watch_after_disconnect, route_watch_step,
        routes_default_microphone_through_server, source_output_needs_move,
        source_output_route_matches, started_input_source_output, system_audio_startup_attach,
        uses_default_pulse_input, wait_for_audio_after_route, wait_for_started_source_output,
    };
    use tokio_util::sync::CancellationToken;

    #[test]
    fn cancelled_system_route_does_not_probe_or_publish_a_stream() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let observed = std::sync::atomic::AtomicBool::new(true);
        let result = wait_for_started_source_output(&[], &observed, &cancel, || {
            panic!("cancelled route must not inspect Pulse")
        });
        assert!(result.is_err());
    }

    #[test]
    fn system_audio_reconnect_selects_output_monitor_instead_of_default_microphone() {
        let sources = "1\tmicrophone\n2\tother.monitor\n3\tspeakers.monitor\n";
        assert_eq!(
            pulse_input_route_destination(
                sources,
                PulseInputRole::SystemAudio,
                Some("microphone"),
                Some("speakers")
            ),
            Some((3, "speakers.monitor".to_string()))
        );
    }

    #[test]
    fn microphone_reconnect_retains_default_microphone_instead_of_output_monitor() {
        let sources = "1\tmicrophone\n2\tspeakers.monitor\n";
        assert_eq!(
            pulse_input_route_destination(
                sources,
                PulseInputRole::Microphone,
                Some("microphone"),
                Some("speakers")
            ),
            Some((1, "microphone".to_string()))
        );
    }

    #[test]
    fn system_audio_reconnect_does_not_fall_back_to_a_microphone() {
        assert_eq!(
            pulse_input_route_destination(
                "1\tmicrophone\n",
                PulseInputRole::SystemAudio,
                Some("microphone"),
                Some("speakers")
            ),
            None
        );
    }

    #[test]
    fn system_audio_reconnect_follows_the_current_default_output() {
        let sources = "1\tmicrophone\n2\told.monitor\n3\tnew.monitor\n";
        assert_eq!(
            pulse_input_route_destination(
                sources,
                PulseInputRole::SystemAudio,
                Some("microphone"),
                Some("new")
            ),
            Some((3, "new.monitor".to_string()))
        );
    }

    #[test]
    fn system_audio_stays_on_an_output_monitor() {
        let sources = "74\talsa_input.pci-analog-stereo\n42\tcap_null.monitor\n";
        assert_eq!(
            plan_system_audio_route(10, &[(10, 42), (11, 74)], sources, Some("cap_null.monitor")),
            SystemAudioRoutePlan::Keep
        );
        assert_eq!(
            plan_system_audio_route(10, &[(10, 42)], "42\tauto_null.monitor\n", None),
            SystemAudioRoutePlan::Keep
        );
    }

    #[test]
    fn system_audio_on_a_microphone_reattaches_when_a_monitor_exists() {
        let sources = "74\talsa_input.pci-analog-stereo\n42\tspeakers.monitor\n";
        assert_eq!(
            plan_system_audio_route(10, &[(10, 74), (11, 74)], sources, Some("speakers.monitor")),
            SystemAudioRoutePlan::Reattach
        );
    }

    #[test]
    fn system_audio_on_a_microphone_is_lost_without_an_output_monitor() {
        let sources = "74\talsa_input.pci-analog-stereo\n";
        for monitor in [None, Some("alsa_input.pci-analog-stereo"), Some(".monitor")] {
            assert_eq!(
                plan_system_audio_route(10, &[(10, 74)], sources, monitor),
                SystemAudioRoutePlan::Lost,
                "{monitor:?}"
            );
        }
        assert_eq!(
            plan_system_audio_route(
                10,
                &[(10, 3)],
                "3\tOutput Monitor\n",
                Some("Output Monitor")
            ),
            SystemAudioRoutePlan::Lost
        );
    }

    #[test]
    fn system_audio_chunks_before_a_microphone_reroute_are_never_forwarded() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        staging.note_attached(started);
        assert!(staging.push(started + Duration::from_millis(10), "monitor"));
        assert!(staging.push(started + Duration::from_millis(20), "microphone"));

        let released = staging.observe(SystemAudioRouteCheck::NotOnMonitor {
            observed_at: started + Duration::from_millis(25),
        });
        assert!(released.is_empty());
        assert_eq!(staging.pending_len(), 0);

        let reattached = started + Duration::from_millis(30);
        staging.note_attached(reattached);
        assert!(!staging.push(started + Duration::from_millis(20), "late microphone"));
        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(80),
        });
        assert!(
            released.is_empty(),
            "microphone audio was forwarded: {released:?}"
        );
    }

    #[test]
    fn system_audio_samples_staged_before_lock_are_released_by_a_monitor_check() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        staging.note_attached(started);
        assert!(staging.push(started + Duration::from_millis(5), "startup"));

        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(15),
        });
        assert_eq!(released, vec!["startup"]);
    }

    #[test]
    fn system_audio_delayed_chunk_after_a_monitor_check_is_kept_for_the_next_check() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        staging.note_attached(started);
        assert!(staging.push(started + Duration::from_millis(10), "live"));
        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(30),
        });
        assert_eq!(released, vec!["live"]);

        assert!(
            staging.push(started + Duration::from_millis(60), "later"),
            "audio captured after the check was discarded"
        );
        assert!(
            staging.push(started + Duration::from_millis(20), "delayed"),
            "a safe chunk captured before the check was discarded when it arrived late"
        );
        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(50),
        });
        assert_eq!(released, vec!["delayed"]);
        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(80),
        });
        assert_eq!(released, vec!["later"]);
    }

    #[test]
    fn system_audio_late_chunk_from_before_a_microphone_reroute_is_dropped() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        staging.note_attached(started);
        assert!(staging.push(started + Duration::from_millis(10), "monitor"));
        let released = staging.observe(SystemAudioRouteCheck::NotOnMonitor {
            observed_at: started + Duration::from_millis(40),
        });
        assert!(released.is_empty());
        assert_eq!(staging.pending_len(), 0);
        assert!(
            !staging.push(started + Duration::from_millis(20), "during microphone"),
            "audio captured before the reroute was staged"
        );
    }

    #[test]
    fn system_audio_confirmed_monitor_releases_only_chunks_from_before_the_check() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        staging.note_attached(started);
        assert!(staging.push(started + Duration::from_millis(10), "before"));
        assert!(staging.push(started + Duration::from_millis(50), "during"));

        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(30),
        });
        assert_eq!(released, vec!["before"]);

        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(80),
        });
        assert_eq!(released, vec!["during"]);
    }

    #[test]
    fn system_audio_staging_drops_audio_held_longer_than_the_bound() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(1));
        staging.note_attached(started);
        assert!(staging.push(started + Duration::from_millis(10), "old"));
        assert!(staging.push(started + Duration::from_secs(2), "new"));
        assert_eq!(staging.pending_len(), 1);

        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_secs(3),
        });
        assert_eq!(released, vec!["new"]);
    }

    #[test]
    fn system_audio_first_monitor_read_does_not_release_unproven_chunks() {
        let started = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        assert!(staging.push(started + Duration::from_millis(10), "unproven"));
        let released = staging.observe(SystemAudioRouteCheck::OnMonitor {
            check_started: started + Duration::from_millis(20),
        });
        assert!(released.is_empty());
        assert_eq!(staging.pending_len(), 0);
    }

    #[test]
    fn only_capture_route_events_wake_the_system_audio_check() {
        for line in [
            "Event 'change' on source-output #42",
            "Event 'remove' on sink #7",
            "Event 'new' on source #9",
            "Event 'change' on server #4294967295",
            "Event 'change' on card #3",
        ] {
            assert!(route_event_is_relevant(line), "{line}");
        }
        for line in [
            "Event 'change' on sink-input #12",
            "Event 'new' on client #88",
            "Event 'remove' on module #5",
        ] {
            assert!(!route_event_is_relevant(line), "{line}");
        }
    }

    #[test]
    fn a_quiet_subscription_proves_the_route_without_running_pactl() {
        let keep = Some(SystemAudioRoutePlan::Keep);
        let recent = Some(Duration::from_millis(100));
        assert_eq!(
            route_watch_step(false, recent, keep),
            RouteWatchStep::QuietProof
        );
        assert_eq!(
            route_watch_step(true, recent, keep),
            RouteWatchStep::Inspect
        );
        assert_eq!(route_watch_step(false, None, keep), RouteWatchStep::Inspect);
        assert_eq!(
            route_watch_step(false, Some(Duration::from_secs(2)), keep),
            RouteWatchStep::Inspect
        );
        for unproven in [
            None,
            Some(SystemAudioRoutePlan::Lost),
            Some(SystemAudioRoutePlan::Reattach),
            Some(SystemAudioRoutePlan::Ignore),
        ] {
            assert_eq!(
                route_watch_step(false, recent, unproven),
                RouteWatchStep::Wait,
                "{unproven:?}"
            );
        }
    }

    #[test]
    fn closed_system_audio_subscription_waits_instead_of_spinning() {
        let mut backoff = Duration::from_millis(200);
        let mut previous = Duration::ZERO;
        for _ in 0..6 {
            let (wait, next) = route_watch_after_disconnect(backoff);
            assert!(wait >= Duration::from_millis(200));
            assert!(wait >= previous);
            assert!(wait > Duration::ZERO);
            previous = wait;
            backoff = next;
        }
        assert_eq!(backoff, Duration::from_secs(2));
        assert_eq!(
            route_watch_after_disconnect(backoff).1,
            Duration::from_secs(2)
        );
        assert_eq!(
            route_watch_after_disconnect(Duration::ZERO).0,
            Duration::from_millis(200)
        );
    }

    #[test]
    fn system_audio_route_ignores_a_missing_stream_or_source_name() {
        let sources = "42\tcap_null.monitor\n";
        assert_eq!(
            plan_system_audio_route(10, &[(11, 42)], sources, Some("cap_null.monitor")),
            SystemAudioRoutePlan::Ignore
        );
        assert_eq!(
            plan_system_audio_route(10, &[(10, 99)], sources, Some("cap_null.monitor")),
            SystemAudioRoutePlan::Ignore
        );
    }
    use crate::feeds::microphone::MicrophoneFeed;
    use cap_timestamp::{Timestamp, Timestamps};
    use kameo::Actor as _;
    use std::{
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        time::{Duration, Instant},
    };

    #[test]
    fn ambiguous_loopback_waits_for_verified_pulse_monitor() {
        let devices = ["Loopback", "pulse", "default"].map(str::to_string);

        assert_eq!(preferred_system_audio_device(&devices, false), None);
        assert_eq!(
            preferred_system_audio_device(&devices, true),
            Some("Loopback")
        );
    }

    #[test]
    fn explicit_monitor_and_stereo_mix_remain_direct_inputs() {
        let devices = ["Loopback", "Stereo Mix", "Output Monitor"].map(str::to_string);

        assert_eq!(
            preferred_system_audio_device(&devices, false),
            Some("Output Monitor")
        );

        let devices = ["Loopback", "Stereo Mix"].map(str::to_string);

        assert_eq!(
            preferred_system_audio_device(&devices, false),
            Some("Stereo Mix")
        );
    }

    #[test]
    fn default_sink_monitor_precedes_other_monitor_sources() {
        let default =
            pactl_monitor_preference("cap_validation_sink.monitor", Some("cap_validation_sink"));
        let suspended = pactl_monitor_preference(
            "alsa_output.platform-snd_aloop.monitor",
            Some("cap_validation_sink"),
        );

        assert_eq!(default, Some((0, 0)));
        assert_eq!(suspended, Some((1, 0)));
        assert!(default < suspended);
        assert_eq!(
            pactl_monitor_preference("cap_validation_sink.monitor", None),
            Some((1, 0))
        );
    }

    #[test]
    fn source_outputs_only_include_the_current_process() {
        let outputs = serde_json::json!([
            { "index": 11, "source": 5, "properties": { "application.process.id": "41" } },
            { "index": 12, "source": 6, "properties": { "application.process.id": "42" } },
            { "index": 13, "source": 7, "properties": { "application.process.id": "42" } }
        ]);

        assert_eq!(
            process_source_output_ids(outputs.as_array().unwrap(), "42").unwrap(),
            vec![
                PactlSourceOutput { id: 12, source: 6 },
                PactlSourceOutput { id: 13, source: 7 }
            ]
        );
    }

    #[test]
    fn only_one_new_system_audio_stream_is_accepted() {
        let previous = [PactlSourceOutput { id: 11, source: 3 }];
        let current = [
            PactlSourceOutput { id: 11, source: 2 },
            PactlSourceOutput { id: 12, source: 2 },
        ];

        assert_eq!(
            newly_created_source_output(&previous, &current).unwrap(),
            12
        );
        assert!(newly_created_source_output(&previous, &previous).is_err());

        let ambiguous = [
            PactlSourceOutput { id: 11, source: 2 },
            PactlSourceOutput { id: 12, source: 2 },
            PactlSourceOutput { id: 13, source: 2 },
        ];

        assert!(newly_created_source_output(&previous, &ambiguous).is_err());
    }

    #[test]
    fn default_input_waits_for_capture_instead_of_selecting_a_probe_stream() {
        let previous = [PactlSourceOutput { id: 11, source: 3 }];
        let probing = [
            PactlSourceOutput { id: 11, source: 3 },
            PactlSourceOutput { id: 12, source: 3 },
        ];
        let capturing = [
            PactlSourceOutput { id: 11, source: 3 },
            PactlSourceOutput { id: 13, source: 2 },
        ];

        assert_eq!(
            started_input_source_output(&previous, &probing, false).unwrap(),
            None
        );
        assert_eq!(
            started_input_source_output(&previous, &capturing, true).unwrap(),
            Some(13)
        );
        assert_eq!(
            started_input_source_output(&previous, &previous, true).unwrap(),
            None
        );
    }

    #[test]
    fn pulse_input_accepts_a_buffered_first_callback() {
        let observed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let callback = scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(650));
                observed.store(true, Ordering::Release);
            });
            let output =
                wait_for_started_source_output(&[], &observed, &CancellationToken::new(), || {
                    Ok(vec![PactlSourceOutput { id: 12, source: 3 }])
                });
            callback.join().unwrap();
            assert_eq!(output.unwrap(), PactlSourceOutput { id: 12, source: 3 });
        });
    }

    #[tokio::test]
    async fn system_audio_retries_initial_input_connection_failures() {
        let attempts = AtomicUsize::new(0);
        let closed = AtomicUsize::new(0);
        let input = retry_system_audio_connection(
            || {
                let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                assert_eq!(closed.load(Ordering::Relaxed), attempt);
                std::future::ready(if attempt == 0 {
                    Err(anyhow::anyhow!("Default input route was not applied"))
                } else {
                    Ok(42)
                })
            },
            || {
                closed.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Ok(()))
            },
        )
        .await
        .unwrap();

        assert_eq!(input, 42);
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(closed.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn system_audio_connection_retries_are_bounded_and_close_the_final_input() {
        let attempts = AtomicUsize::new(0);
        let closed = AtomicUsize::new(0);
        let result = retry_system_audio_connection(
            || {
                attempts.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Err::<(), _>(anyhow::anyhow!("Input route was not applied")))
            },
            || {
                closed.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Ok(()))
            },
        )
        .await;

        assert!(result.is_err());
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        assert_eq!(closed.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn system_audio_does_not_reconnect_when_the_previous_input_cannot_close() {
        let attempts = AtomicUsize::new(0);
        let result = retry_system_audio_connection(
            || {
                attempts.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Err::<(), _>(anyhow::anyhow!("Input route was not applied")))
            },
            || std::future::ready(Err(anyhow::anyhow!("Input is still locked"))),
        )
        .await;

        assert_eq!(result.unwrap_err().to_string(), "Input is still locked");
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn system_audio_waits_for_samples_captured_after_the_route_change() {
        let routed_at = Timestamps::now();
        let (sender, receiver) = flume::bounded(2);
        sender
            .send(Timestamp::Instant(
                routed_at
                    .instant()
                    .checked_sub(Duration::from_millis(100))
                    .unwrap(),
            ))
            .unwrap();
        let ready = wait_for_audio_after_route(receiver.stream(), routed_at);
        tokio::pin!(ready);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut ready)
                .await
                .is_err()
        );
        sender.send(Timestamp::Instant(Instant::now())).unwrap();
        ready.await.unwrap();
    }

    #[tokio::test]
    async fn system_audio_readiness_rejects_a_closed_input() {
        let result = wait_for_audio_after_route(futures::stream::empty(), Timestamps::now()).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn system_audio_releases_its_feed_even_when_other_references_remain() {
        let (error_tx, _error_rx) = flume::bounded(1);
        let feed = MicrophoneFeed::spawn(MicrophoneFeed::new(error_tx));
        feed.wait_for_startup().await;
        assert!(feed.is_alive());

        let owned = OwnedSystemAudioFeed {
            actor: feed.clone(),
            build_scope: None,
            stopped: false,
        };
        drop(owned);

        tokio::time::timeout(Duration::from_secs(1), feed.wait_for_stop())
            .await
            .unwrap();
        assert!(!feed.is_alive());
    }

    #[tokio::test]
    async fn failed_resume_scope_joins_its_private_system_audio_actor_shutdown() {
        let (error_tx, _error_rx) = flume::bounded(1);
        let feed = MicrophoneFeed::spawn(MicrophoneFeed::new(error_tx));
        feed.wait_for_startup().await;
        let scope = crate::output_pipeline::PipelineBuildScope::new();
        let owned = scope
            .run(async {
                OwnedSystemAudioFeed {
                    actor: feed.clone(),
                    build_scope: crate::output_pipeline::PipelineBuildScope::current(),
                    stopped: false,
                }
            })
            .await;
        drop(owned);
        tokio::time::timeout(Duration::from_secs(1), scope.cancel_and_join())
            .await
            .unwrap()
            .unwrap();
        assert!(!feed.is_alive());
    }

    #[test]
    fn remembered_monitor_input_returns_to_selected_microphone() {
        assert_eq!(
            previous_source_destination(2, 2, "desktop.monitor", Some("microphone.monitor")),
            "microphone.monitor"
        );
        assert_eq!(
            previous_source_destination(7, 2, "desktop.monitor", Some("microphone.monitor")),
            "7"
        );
        assert_eq!(
            previous_source_destination(2, 2, "desktop.monitor", Some("desktop.monitor")),
            "2"
        );
        assert_eq!(
            previous_source_destination(2, 2, "desktop.monitor", None),
            "2"
        );
    }

    #[test]
    fn correctly_routed_streams_are_not_interrupted() {
        assert!(!source_output_needs_move(2, Some(2)));
        assert!(source_output_needs_move(2, Some(3)));
        assert!(source_output_needs_move(2, None));

        let sources = "2 desktop.monitor module-null-sink\n3 microphone.monitor module-null-sink";
        assert_eq!(pactl_source_index(sources, "microphone.monitor"), Some(3));
        assert_eq!(pactl_source_index(sources, "missing.monitor"), None);
    }

    #[test]
    fn routing_acknowledgement_requires_the_requested_source() {
        let unchanged = [PactlSourceOutput {
            id: 1128,
            source: 61,
        }];
        let routed = [PactlSourceOutput {
            id: 1128,
            source: 47,
        }];

        assert!(!source_output_route_matches(&unchanged, 1128, 47).unwrap());
        assert!(source_output_route_matches(&routed, 1128, 47).unwrap());
        assert!(source_output_route_matches(&[], 1128, 47).is_err());
        assert!(source_output_route_matches(&routed, 1129, 47).is_err());
    }

    #[test]
    fn the_default_microphone_is_missing_once_the_server_has_no_input() {
        use super::default_source_is_a_microphone;

        assert!(default_source_is_a_microphone(Some(
            "alsa_input.pci-0000_00_1f.3.analog-stereo"
        )));
        assert!(default_source_is_a_microphone(Some(
            "bluez_input.00_11_22.0"
        )));
        assert!(default_source_is_a_microphone(None));
        for gone in [
            "@DEFAULT_SOURCE@",
            "auto_null.monitor",
            "auto_null",
            "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
        ] {
            assert!(!default_source_is_a_microphone(Some(gone)), "{gone}");
        }
    }

    #[test]
    fn only_a_default_microphone_on_the_bare_sound_card_moves_to_the_sound_server() {
        use super::alsa_input_backend::CaptureBackend::{Hardware, Other, Pulse};

        let source = || Some("alsa_input.pci-0000_00_1f.3.analog-stereo".to_string());
        assert!(routes_default_microphone_through_server(
            "default",
            || Some(Hardware),
            || Some(Pulse),
            source
        ));
        assert!(routes_default_microphone_through_server(
            "Default",
            || Some(Hardware),
            || Some(Pulse),
            source
        ));
        for (default, pulse) in [
            (Some(Pulse), Some(Pulse)),
            (Some(Other), Some(Pulse)),
            (None, Some(Pulse)),
            (Some(Hardware), None),
            (Some(Hardware), Some(Other)),
        ] {
            assert!(!routes_default_microphone_through_server(
                "default",
                || default,
                || pulse,
                source
            ));
        }
        assert!(!routes_default_microphone_through_server(
            "default",
            || Some(Hardware),
            || Some(Pulse),
            || None
        ));
        assert!(!routes_default_microphone_through_server(
            "default",
            || Some(Hardware),
            || Some(Pulse),
            || Some("alsa_output.pci-0000_00_1f.3.analog-stereo.monitor".to_string())
        ));
        for label in ["pulse", "pipewire", "HDA Intel PCH", "USB Microphone"] {
            assert!(!routes_default_microphone_through_server(
                label,
                || panic!("a named input never reads the ALSA configuration"),
                || panic!("a named input never reads the ALSA configuration"),
                || panic!("a named input never asks the sound server"),
            ));
        }
    }

    #[test]
    fn named_monitor_input_watches_its_own_output_before_ready() {
        assert_eq!(
            system_audio_startup_attach(PulseInputRole::SystemAudio, false, true),
            Some(SystemAudioStartupAttach::WatchDirectOutput)
        );
        assert_eq!(
            system_audio_startup_attach(PulseInputRole::SystemAudio, true, false),
            Some(SystemAudioStartupAttach::FollowPreparedRoute)
        );
        assert_eq!(
            system_audio_startup_attach(PulseInputRole::SystemAudio, false, false),
            None,
            "a loopback opened straight from the card has no Pulse stream to wait for"
        );
        assert_eq!(
            system_audio_startup_attach(PulseInputRole::Microphone, false, true),
            None
        );
        assert!(!uses_default_pulse_input(
            "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"
        ));
        let previous = [PactlSourceOutput { id: 1, source: 2 }];
        let started = wait_for_started_source_output(
            &previous,
            &std::sync::atomic::AtomicBool::new(true),
            &CancellationToken::new(),
            || {
                Ok(vec![
                    PactlSourceOutput { id: 1, source: 2 },
                    PactlSourceOutput { id: 9, source: 4 },
                ])
            },
        )
        .unwrap();
        assert_eq!(started.id, 9);
    }

    #[test]
    fn only_generic_pulse_devices_follow_the_default_input() {
        assert!(uses_default_pulse_input("default"));
        assert!(uses_default_pulse_input("PULSE"));
        assert!(!uses_default_pulse_input("USB Microphone"));
        assert!(!uses_default_pulse_input("desktop.monitor"));
        assert!(!uses_default_pulse_input("hw:1,0"));
        assert!(!uses_default_pulse_input("pipewire"));
    }
}

#[cfg(test)]
mod pipewire_frame_tests {
    use super::{
        FrameScaler, FrameTarget, KeptCapture, LinuxCaptureSource, PipewireNodeInput, VideoInfo,
        capture_pipewire_node, follow_kept_capture, frame_from_pipewire_data,
        pipewire_dmabuf_format_param, pipewire_format_param, prefers_wayland_environment,
        prepare_pipewire_frame, spa, wayland_area_matches_display, wayland_video_info,
    };
    use std::os::fd::AsRawFd;

    /// GitHub #2941: niri 26.04 shares screencasts only as DMA-BUFs with a
    /// mandatory modifier, which 0.6.1 never offered, so nothing was ever
    /// captured. This records from a producer that negotiates and shares
    /// frames the way niri does (scripts/linux-desktop-harness/niri-screencast)
    /// through Cap's real PipeWire capture loop.
    #[test]
    #[ignore = "needs a PipeWire daemon and CAP_FAKE_NIRI_PRODUCER"]
    fn frames_from_a_producer_that_shares_only_dmabufs_are_captured() {
        use std::io::BufRead;

        let producer = std::env::var("CAP_FAKE_NIRI_PRODUCER")
            .expect("set CAP_FAKE_NIRI_PRODUCER to the built producer");
        let mut child = std::process::Command::new(producer)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let stdout = child.stdout.take().unwrap();
        let child = Kill(child);
        let (node_tx, node_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if let Some(node) = line.strip_prefix("node ") {
                    let _ = node_tx.send(node.trim().parse::<u32>().unwrap());
                }
            }
        });
        let node_id = node_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the producer announced no node");

        let runtime = std::env::var("PIPEWIRE_RUNTIME_DIR")
            .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
            .unwrap();
        let socket =
            std::os::unix::net::UnixStream::connect(format!("{runtime}/pipewire-0")).unwrap();
        let (video_tx, mut video_rx) = futures::channel::mpsc::channel(4);
        let (health_tx, _health_rx) = tokio::sync::mpsc::channel(16);
        let stop = tokio_util::sync::CancellationToken::new();
        let capture = std::thread::spawn({
            let stop = stop.clone();
            move || {
                capture_pipewire_node(
                    VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 640, 360, 30),
                    PipewireNodeInput {
                        fd: socket.into(),
                        node_id,
                        fps: 30,
                        crop_bounds: None,
                        video_crop_meta: false,
                        keep_shape: false,
                    },
                    FrameTarget::Fixed {
                        video_tx,
                        health_tx,
                    },
                    stop,
                )
            }
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut frames = Vec::new();
        loop {
            if frames.len() >= 10 || std::time::Instant::now() >= deadline || capture.is_finished()
            {
                break;
            }
            match video_rx.try_next() {
                Ok(Some(frame)) => frames.push(frame.inner),
                Ok(None) => break,
                Err(_) => std::thread::park_timeout(std::time::Duration::from_millis(10)),
            }
        }
        stop.cancel();
        let result = capture.join().unwrap();
        drop(child);
        assert!(
            frames.len() >= 10,
            "captured {} frames; capture ended with {result:?}",
            frames.len()
        );
        result.unwrap();
        let mut levels = std::collections::BTreeSet::new();
        for frame in &frames {
            assert_eq!((frame.width(), frame.height()), (640, 360));
            let pixel = &frame.data(0)[..4];
            assert_eq!(&pixel[1..3], &[0x40, 0x80], "{pixel:?}");
            levels.insert(pixel[0]);
        }
        assert!(
            levels.len() > 1,
            "every captured frame was the same picture"
        );
    }

    /// A Studio recording keeps one stream through pause and resume: frames
    /// reach a segment only while it is attached, the newest frame seen while
    /// paused comes first on attach, and the stream ends with its last holder.
    /// The name extends the test above, so the job that runs it runs this too.
    #[test]
    #[ignore = "needs a PipeWire daemon and CAP_FAKE_NIRI_PRODUCER"]
    fn frames_from_a_producer_that_shares_only_dmabufs_are_captured_through_a_kept_stream() {
        use std::io::BufRead;
        use std::time::{Duration, Instant};

        let producer = std::env::var("CAP_FAKE_NIRI_PRODUCER")
            .expect("set CAP_FAKE_NIRI_PRODUCER to the built producer");
        let mut child = std::process::Command::new(producer)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let stdout = child.stdout.take().unwrap();
        let child = Kill(child);
        let (node_tx, node_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if let Some(node) = line.strip_prefix("node ") {
                    let _ = node_tx.send(node.trim().parse::<u32>().unwrap());
                }
            }
        });
        let node_id = node_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the producer announced no node");
        let runtime = std::env::var("PIPEWIRE_RUNTIME_DIR")
            .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
            .unwrap();
        let socket =
            std::os::unix::net::UnixStream::connect(format!("{runtime}/pipewire-0")).unwrap();
        let capture = KeptCapture::start(
            VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 640, 360, 30),
            PipewireNodeInput {
                fd: socket.into(),
                node_id,
                fps: 30,
                crop_bounds: None,
                video_crop_meta: false,
                keep_shape: false,
            },
            (),
            None,
        )
        .unwrap();
        let kept = capture.0.frames.clone();

        // A segment records until its stop token is cancelled.
        let segment = |wanted: usize| {
            let (video_tx, mut video_rx) = futures::channel::mpsc::channel(64);
            let (health_tx, _health_rx) = tokio::sync::mpsc::channel(16);
            let stop = tokio_util::sync::CancellationToken::new();
            let attached = Instant::now();
            let follower = std::thread::spawn({
                let capture = capture.clone();
                let stop = stop.clone();
                move || follow_kept_capture(capture, video_tx, health_tx, stop)
            });
            let deadline = attached + Duration::from_secs(15);
            let mut arrivals = Vec::new();
            while arrivals.len() < wanted && Instant::now() < deadline {
                match video_rx.try_next() {
                    Ok(Some(frame)) => arrivals.push((attached.elapsed(), frame.inner)),
                    Ok(None) => break,
                    Err(_) => std::thread::park_timeout(Duration::from_millis(5)),
                }
            }
            stop.cancel();
            follower.join().unwrap().unwrap();
            // Detached: the sender is gone, so nothing more can arrive.
            while let Ok(Some(_)) = video_rx.try_next() {}
            assert!(
                matches!(video_rx.try_next(), Ok(None)),
                "the segment's sender outlived its detach"
            );
            arrivals
        };

        // Paused from the start: frames are only parked.
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            kept.latest.lock().is_some(),
            "no frame was kept while paused"
        );
        let first = segment(10);
        assert!(
            first.len() >= 10,
            "first segment got {} frames",
            first.len()
        );
        assert!(
            first[0].0 < Duration::from_millis(100),
            "the newest paused frame came {:?} after attach",
            first[0].0
        );
        assert!(kept.sink.lock().is_none());

        // Paused again, then resumed on the same stream.
        std::thread::sleep(Duration::from_millis(1500));
        let resumed = segment(10);
        assert!(
            resumed.len() >= 10,
            "resumed segment got {} frames",
            resumed.len()
        );
        for (_, frame) in first.iter().chain(&resumed) {
            assert_eq!((frame.width(), frame.height()), (640, 360));
        }
        assert!(kept.ended.lock().is_none(), "the kept stream ended early");

        // The last holder gone, the stream stops.
        drop(capture);
        let deadline = Instant::now() + Duration::from_secs(5);
        while kept.ended.lock().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            kept.ended.lock().as_deref(),
            Some("The screen capture stopped"),
            "the kept stream did not stop with its last holder"
        );
        drop(child);
    }

    /// The screen changes several times before the first segment, faster than
    /// any rate limit, then holds still. Each resume after a pause on the still
    /// screen must start with the screen as it is: the producer's new frame
    /// when it sends one on STREAMING, like mutter, else the kept one.
    #[test]
    #[ignore = "needs a PipeWire daemon and CAP_FAKE_NIRI_PRODUCER"]
    fn frames_from_a_producer_that_shares_only_dmabufs_are_captured_through_a_kept_stream_after_a_still_pause()
     {
        kept_stream_still_pause(true);
    }

    /// A producer that sends only on damage: a resume on a still screen
    /// still starts with a frame, so the segment and its audio are kept.
    #[test]
    #[ignore = "needs a PipeWire daemon and CAP_FAKE_NIRI_PRODUCER"]
    fn frames_from_a_producer_that_shares_only_dmabufs_are_captured_through_a_kept_stream_after_a_still_pause_without_a_new_frame()
     {
        kept_stream_still_pause(false);
    }

    fn kept_stream_still_pause(restream: bool) {
        use std::io::BufRead;
        use std::time::{Duration, Instant};

        const FRAMES: u64 = 20;
        let producer = std::env::var("CAP_FAKE_NIRI_PRODUCER")
            .expect("set CAP_FAKE_NIRI_PRODUCER to the built producer");
        let mut child = std::process::Command::new(producer)
            .env("CAP_FAKE_PRODUCER_FRAMES", FRAMES.to_string())
            .envs(restream.then_some(("CAP_FAKE_PRODUCER_RESTREAM", "1")))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let stdout = child.stdout.take().unwrap();
        let child = Kill(child);
        let (node_tx, node_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if let Some(node) = line.strip_prefix("node ") {
                    let _ = node_tx.send(node.trim().parse::<u32>().unwrap());
                }
            }
        });
        let node_id = node_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the producer announced no node");
        let runtime = std::env::var("PIPEWIRE_RUNTIME_DIR")
            .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
            .unwrap();
        let socket =
            std::os::unix::net::UnixStream::connect(format!("{runtime}/pipewire-0")).unwrap();
        let capture = KeptCapture::start(
            VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 640, 360, 30),
            PipewireNodeInput {
                fd: socket.into(),
                node_id,
                fps: 30,
                crop_bounds: None,
                video_crop_meta: false,
                keep_shape: false,
            },
            (),
            None,
        )
        .unwrap();

        // A segment records for a second, then stops.
        let segment = || {
            let (video_tx, mut video_rx) = futures::channel::mpsc::channel(64);
            let (health_tx, _health_rx) = tokio::sync::mpsc::channel(16);
            let stop = tokio_util::sync::CancellationToken::new();
            let follower = std::thread::spawn({
                let capture = capture.clone();
                let stop = stop.clone();
                move || follow_kept_capture(capture, video_tx, health_tx, stop)
            });
            let deadline = Instant::now() + Duration::from_secs(1);
            let mut frames = Vec::new();
            while Instant::now() < deadline {
                match video_rx.try_next() {
                    Ok(Some(frame)) => frames.push(frame.inner),
                    Ok(None) => break,
                    Err(_) => std::thread::park_timeout(Duration::from_millis(5)),
                }
            }
            stop.cancel();
            follower.join().unwrap().unwrap();
            frames
        };
        let level = |frame: u64| (16 + (frame * 8) % 224) as u8;

        // Before the first segment every frame is kept (30 a second), then still.
        std::thread::sleep(Duration::from_secs(3));
        let first = segment();
        let frame = first.first().expect("no first frame on a still screen");
        assert_eq!(
            frame.data(0)[0],
            level(FRAMES - 1),
            "the first frame is not the last change"
        );
        // Paused: the stream is inactive. A producer that, like mutter, sends
        // its current screen when the stream is active again starts the
        // resumed segment with that; one that sends nothing gets the last
        // frame before the pause, which is still the screen.
        for resume in 0..2 {
            std::thread::sleep(Duration::from_millis(500));
            let resumed = segment();
            let frame = resumed
                .first()
                .unwrap_or_else(|| panic!("no frame after resume {resume} on a still screen"));
            assert_eq!(
                frame.data(0)[0],
                if restream {
                    level(FRAMES + resume)
                } else {
                    level(FRAMES - 1)
                },
                "the first frame after resume {resume} is not the screen at resume"
            );
        }
        drop(capture);
        drop(child);
    }

    /// niri 26.04 shares only DMA-BUFs: the buffer is not mapped for the
    /// consumer, `maxsize` is 1 and the chunk carries just stride and offset.
    /// 0.6.1 rejected every such frame ("buffer was not memory-mapped").
    #[test]
    fn an_unmapped_dmabuf_frame_is_read_from_its_file_descriptor() {
        let (width, height, stride) = (4usize, 3usize, 24usize);
        let mut bytes = vec![0u8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let pixel = &mut bytes[y * stride + x * 4..][..4];
                pixel.copy_from_slice(&[x as u8, y as u8, 0x80, 0xff]);
            }
        }
        let file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut &file, &bytes).unwrap();

        let mut chunk = spa::sys::spa_chunk {
            offset: 0,
            size: 0,
            stride: stride as i32,
            flags: 0,
        };
        let mut raw: spa::sys::spa_data = unsafe { std::mem::zeroed() };
        raw.type_ = spa::sys::SPA_DATA_DmaBuf;
        raw.flags = spa::sys::SPA_DATA_FLAG_READWRITE;
        raw.fd = i64::from(file.as_raw_fd());
        raw.maxsize = 1;
        raw.data = std::ptr::null_mut();
        raw.chunk = &mut chunk;
        let data = unsafe { &mut *(&mut raw as *mut spa::sys::spa_data as *mut spa::buffer::Data) };

        let mut format = spa::param::video::VideoInfoRaw::new();
        format.set_format(spa::param::video::VideoFormat::BGRx);
        format.set_size(spa::utils::Rectangle {
            width: width as u32,
            height: height as u32,
        });
        format.set_modifier(0);
        let frame = frame_from_pipewire_data(data, format, None)
            .unwrap()
            .expect("a frame");
        assert_eq!((frame.width(), frame.height()), (4, 3));
        assert_eq!(frame.format(), ffmpeg::format::Pixel::BGRZ);
        for y in 0..height {
            let row = &frame.data(0)[y * frame.stride(0)..][..width * 4];
            assert_eq!(row, &bytes[y * stride..][..width * 4], "row {y}");
        }
    }

    /// xdg-desktop-portal-wlr shares memfds with no data flags, so PipeWire
    /// maps them PROT_NONE for the consumer (#4560).
    #[test]
    fn an_unreadable_memfd_frame_is_read_from_its_file_descriptor() {
        let (width, height, stride) = (4usize, 3usize, 16usize);
        let mut bytes = vec![0u8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let pixel = &mut bytes[y * stride + x * 4..][..4];
                pixel.copy_from_slice(&[x as u8, y as u8, 0x80, 0xff]);
            }
        }
        let file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut &file, &bytes).unwrap();
        let unreadable = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bytes.len(),
                libc::PROT_NONE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        assert_ne!(unreadable, libc::MAP_FAILED);

        let mut chunk = spa::sys::spa_chunk {
            offset: 0,
            size: bytes.len() as u32,
            stride: stride as i32,
            flags: 0,
        };
        let mut raw: spa::sys::spa_data = unsafe { std::mem::zeroed() };
        raw.type_ = spa::sys::SPA_DATA_MemFd;
        raw.flags = 0;
        raw.fd = i64::from(file.as_raw_fd());
        raw.maxsize = bytes.len() as u32;
        raw.data = unreadable;
        raw.chunk = &mut chunk;
        let data = unsafe { &mut *(&mut raw as *mut spa::sys::spa_data as *mut spa::buffer::Data) };

        let mut format = spa::param::video::VideoInfoRaw::new();
        format.set_format(spa::param::video::VideoFormat::BGRx);
        format.set_size(spa::utils::Rectangle {
            width: width as u32,
            height: height as u32,
        });
        let frame = frame_from_pipewire_data(data, format, None)
            .unwrap()
            .expect("a frame");
        unsafe {
            libc::munmap(unreadable, bytes.len());
        }
        for y in 0..height {
            let row = &frame.data(0)[y * frame.stride(0)..][..width * 4];
            assert_eq!(row, &bytes[y * stride..][..width * 4], "row {y}");
        }
    }

    const MEMFD_FRAME: (usize, usize, usize) = (4, 3, 16);

    fn memfd_frame_bytes(tag: u8) -> Vec<u8> {
        let (width, height, stride) = MEMFD_FRAME;
        let mut bytes = vec![0u8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let pixel = &mut bytes[y * stride + x * 4..][..4];
                pixel.copy_from_slice(&[x as u8, y as u8, tag, 0xff]);
            }
        }
        bytes
    }

    fn visible_rows(bytes: &[u8]) -> Vec<u8> {
        let (width, height, stride) = MEMFD_FRAME;
        (0..height)
            .flat_map(|y| bytes[y * stride..][..width * 4].to_vec())
            .collect()
    }

    fn read_memfd_frame(
        file: &std::fs::File,
        mapped: *mut libc::c_void,
        flags: u32,
        map_offset: u32,
    ) -> Vec<u8> {
        let (width, height, stride) = MEMFD_FRAME;
        let mut chunk = spa::sys::spa_chunk {
            offset: 0,
            size: (stride * height) as u32,
            stride: stride as i32,
            flags: 0,
        };
        let mut raw: spa::sys::spa_data = unsafe { std::mem::zeroed() };
        raw.type_ = spa::sys::SPA_DATA_MemFd;
        raw.flags = flags;
        raw.fd = i64::from(file.as_raw_fd());
        raw.mapoffset = map_offset;
        raw.maxsize = (stride * height) as u32;
        raw.data = mapped;
        raw.chunk = &mut chunk;
        let data = unsafe { &mut *(&mut raw as *mut spa::sys::spa_data as *mut spa::buffer::Data) };

        let mut format = spa::param::video::VideoInfoRaw::new();
        format.set_format(spa::param::video::VideoFormat::BGRx);
        format.set_size(spa::utils::Rectangle {
            width: width as u32,
            height: height as u32,
        });
        let frame = frame_from_pipewire_data(data, format, None)
            .unwrap()
            .expect("a frame");
        (0..height)
            .flat_map(|y| frame.data(0)[y * frame.stride(0)..][..width * 4].to_vec())
            .collect()
    }

    /// GNOME and KDE share memfds PipeWire maps readable. Cap reads that
    /// mapping; the file holds other bytes here, so a read through the file
    /// descriptor would show.
    #[test]
    fn a_readable_memfd_frame_is_read_from_the_mapping_pipewire_made() {
        let file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut &file, &memfd_frame_bytes(0x22)).unwrap();
        let mut mapped = memfd_frame_bytes(0x11);

        let rows = read_memfd_frame(
            &file,
            mapped.as_mut_ptr().cast(),
            spa::sys::SPA_DATA_FLAG_READABLE,
            0,
        );
        assert_eq!(rows, visible_rows(&memfd_frame_bytes(0x11)));
    }

    /// PipeWire before 1.5.81 maps a buffer readable whatever its flags say,
    /// so xdg-desktop-portal-wlr's memfds are read from that mapping there.
    #[test]
    fn a_memfd_frame_without_the_readable_flag_is_read_from_a_mapping_that_can_be_read() {
        let file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut &file, &memfd_frame_bytes(0x22)).unwrap();
        let mut mapped = memfd_frame_bytes(0x11);

        let rows = read_memfd_frame(&file, mapped.as_mut_ptr().cast(), 0, 0);
        assert_eq!(rows, visible_rows(&memfd_frame_bytes(0x11)));
    }

    /// A buffer PipeWire mapped from an offset into its file is read from the
    /// same offset when Cap maps the file itself.
    #[test]
    fn an_unreadable_memfd_frame_is_read_from_its_map_offset() {
        let map_offset = 4096usize;
        let bytes = memfd_frame_bytes(0x33);
        let file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut &file, &vec![0xeeu8; map_offset]).unwrap();
        std::io::Write::write_all(&mut &file, &bytes).unwrap();
        let unreadable = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bytes.len(),
                libc::PROT_NONE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                map_offset as libc::off_t,
            )
        };
        assert_ne!(unreadable, libc::MAP_FAILED);

        let rows = read_memfd_frame(&file, unreadable, 0, map_offset as u32);
        unsafe {
            libc::munmap(unreadable, bytes.len());
        }
        assert_eq!(rows, visible_rows(&bytes));
    }

    #[test]
    fn dmabuf_offer_follows_shared_memory_with_a_mandatory_linear_modifier() {
        let shm = pipewire_format_param(30).unwrap();
        let shm = spa::pod::Pod::from_bytes(&shm)
            .unwrap()
            .as_object()
            .unwrap();
        let modifier = spa::utils::Id(spa::param::format::FormatProperties::VideoModifier.0);
        assert!(shm.find_prop(modifier).is_none());

        let bytes = pipewire_dmabuf_format_param(30).unwrap();
        let object = spa::pod::Pod::from_bytes(&bytes)
            .unwrap()
            .as_object()
            .unwrap();
        let prop = object.find_prop(modifier).expect("a modifier property");
        assert!(prop.flags().contains(spa::pod::PodPropFlags::MANDATORY));
        let (_, value) = spa::pod::deserialize::PodDeserializer::deserialize_from::<
            spa::utils::Choice<i64>,
        >(prop.value().as_bytes())
        .unwrap();
        let spa::utils::ChoiceEnum::Enum { alternatives, .. } = value.1 else {
            panic!("modifier is not an enum choice");
        };
        assert_eq!(alternatives, vec![0]);
    }

    #[test]
    fn wayland_area_requires_the_selected_monitor_in_the_portal() {
        use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

        let selected = LogicalBounds::new(
            LogicalPosition::new(960.0, 0.0),
            LogicalSize::new(960.0, 540.0),
        );
        assert!(wayland_area_matches_display(
            false,
            Some((960, 0)),
            Some((960, 540)),
            selected,
            false,
        ));
        assert!(!wayland_area_matches_display(
            false,
            Some((0, 0)),
            Some((960, 540)),
            selected,
            false,
        ));
        assert!(!wayland_area_matches_display(
            false,
            None,
            Some((960, 540)),
            selected,
            false,
        ));
        assert!(!wayland_area_matches_display(
            false,
            Some((960, 0)),
            Some((1920, 1080)),
            selected,
            false,
        ));
        assert!(wayland_area_matches_display(
            false, None, None, selected, true
        ));
    }

    #[test]
    fn wayland_area_accepts_the_monitor_the_portal_names() {
        use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

        // xdg-desktop-portal-hyprland 1.5: (0, 0) and the buffer size for
        // every monitor, with the monitor's name in mapping_id.
        let right = LogicalBounds::new(
            LogicalPosition::new(1920.0, 0.0),
            LogicalSize::new(1920.0, 1080.0),
        );
        assert!(!wayland_area_matches_display(
            false,
            Some((0, 0)),
            Some((1920, 1080)),
            right,
            false,
        ));
        assert!(wayland_area_matches_display(
            true,
            Some((0, 0)),
            Some((1920, 1080)),
            right,
            false,
        ));

        let scaled = LogicalBounds::new(
            LogicalPosition::new(0.0, 0.0),
            LogicalSize::new(960.0, 540.0),
        );
        assert!(!wayland_area_matches_display(
            false,
            Some((0, 0)),
            Some((1920, 1080)),
            scaled,
            true,
        ));
        assert!(wayland_area_matches_display(
            true,
            Some((0, 0)),
            Some((1920, 1080)),
            scaled,
            true,
        ));
    }

    #[test]
    fn portal_logical_size_does_not_reduce_physical_monitor_capture() {
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 1920, 1080, 60);
        let result = wayland_video_info(Some((960, 540)), output, &LinuxCaptureSource::Display);
        assert_eq!((result.width, result.height), (1920, 1080));
    }

    #[test]
    fn portal_size_does_not_override_capture_limits_or_area_dimensions() {
        for (source, width, height) in [
            (LinuxCaptureSource::Display, 1280, 720),
            (LinuxCaptureSource::Area, 800, 400),
        ] {
            let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, width, height, 60);
            let result = wayland_video_info(Some((1920, 1080)), output, &source);
            assert_eq!((result.width, result.height), (width, height));
        }
    }

    #[test]
    fn portal_window_capture_keeps_its_selected_surface_dimensions() {
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 1920, 1080, 60);
        let source = LinuxCaptureSource::Window {
            id: "0".parse().unwrap(),
        };
        let result = wayland_video_info(Some((641, 481)), output, &source);
        assert_eq!((result.width, result.height), (640, 480));
        let result = wayland_video_info(None, output, &source);
        assert_eq!((result.width, result.height), (1920, 1080));
    }

    #[test]
    fn active_wayland_sessions_use_the_portal_even_with_xwayland() {
        assert!(prefers_wayland_environment(true, false, None));
        assert!(prefers_wayland_environment(true, true, Some("wayland")));
        assert!(prefers_wayland_environment(true, true, Some("Wayland")));
        assert!(!prefers_wayland_environment(true, true, Some("x11")));
        assert!(!prefers_wayland_environment(true, true, None));
        assert!(!prefers_wayland_environment(false, true, Some("wayland")));
    }

    #[test]
    fn matching_pipewire_frames_reuse_owned_pixel_storage_without_a_scaler() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRZ, 16, 12);
        frame.set_pts(Some(73));
        let source = frame.data(0).as_ptr();
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 16, 12, 60);
        let mut scaler: Option<FrameScaler> = None;

        let prepared = prepare_pipewire_frame(frame, &mut scaler, output).unwrap();

        assert_eq!(prepared.data(0).as_ptr(), source);
        assert_eq!(prepared.format(), ffmpeg::format::Pixel::BGRZ);
        assert_eq!(prepared.pts(), Some(73));
        assert!(scaler.is_none());
    }

    #[test]
    fn mismatched_pipewire_pixel_formats_are_converted() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBZ, 16, 12);
        frame.set_pts(Some(31));
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 16, 12, 60);
        let mut scaler: Option<FrameScaler> = None;

        let prepared = prepare_pipewire_frame(frame, &mut scaler, output).unwrap();

        assert_eq!(prepared.format(), ffmpeg::format::Pixel::BGRZ);
        assert_eq!((prepared.width(), prepared.height()), (16, 12));
        assert_eq!(prepared.pts(), Some(31));
        assert!(scaler.is_some());
    }

    #[test]
    fn mismatched_pipewire_dimensions_are_scaled() {
        let frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRZ, 16, 12);
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 8, 6, 60);
        let mut scaler: Option<FrameScaler> = None;

        let prepared = prepare_pipewire_frame(frame, &mut scaler, output).unwrap();

        assert_eq!(prepared.format(), ffmpeg::format::Pixel::BGRZ);
        assert_eq!((prepared.width(), prepared.height()), (8, 6));
        assert!(scaler.is_some());
    }
}

#[cfg(test)]
mod shm_publish_tests {
    use super::{SHM_PLANE_PADDING, shm_plane_linesize};

    #[test]
    fn packed_32bpp_frames_publish_with_their_native_stride() {
        let stride = 1920 * 4;
        let height = 1080;
        let written = stride * height;
        assert_eq!(
            shm_plane_linesize(written, 1920, height, written + SHM_PLANE_PADDING),
            Some(stride as i32)
        );
        let four_k = 3840 * 4;
        let four_k_rows = 2160;
        let four_k_bytes = four_k * four_k_rows;
        assert_eq!(
            shm_plane_linesize(
                four_k_bytes,
                3840,
                four_k_rows,
                four_k_bytes + SHM_PLANE_PADDING
            ),
            Some(four_k as i32)
        );
    }

    #[test]
    fn padded_and_short_rows_follow_the_mapping() {
        let written = 8usize;
        assert_eq!(
            shm_plane_linesize(written, 1, 1, written + SHM_PLANE_PADDING),
            Some(8)
        );
        let stride = 333 * 4;
        let height = 211;
        let plane = stride * height;
        assert_eq!(
            shm_plane_linesize(plane, 333, height, plane + SHM_PLANE_PADDING),
            Some(stride as i32)
        );
        assert_eq!(shm_plane_linesize(plane, 333, height, plane + 63), None);
        assert_eq!(shm_plane_linesize(plane - 1, 333, height, plane + 64), None);
        assert_eq!(shm_plane_linesize(0, 16, 0, 64), None);
    }

    #[test]
    fn padding_matches_ffmpeg_input_overread() {
        assert_eq!(
            SHM_PLANE_PADDING,
            ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize
        );
    }
}

#[cfg(test)]
mod wayland_window_frame_tests {
    use super::{
        CropBounds, PhysicalPosition, PhysicalSize, VideoInfo, bgrz_frame_to_rgb, even_region,
        fit_pipewire_frame, fitted_placement, native_size_video_info, pipewire_crop,
        prepare_pipewire_frame, region_inside,
    };

    fn white_frame(width: u32, height: u32) -> ffmpeg::frame::Video {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRZ, width, height);
        frame.data_mut(0).fill(255);
        frame
    }

    fn white_rows(frame: &ffmpeg::frame::Video) -> Vec<usize> {
        let stride = frame.stride(0);
        (0..frame.height() as usize)
            .filter(|row| frame.data(0)[row * stride + (frame.width() as usize / 2) * 4] == 255)
            .collect()
    }

    fn white_columns(frame: &ffmpeg::frame::Video) -> Vec<usize> {
        let middle = (frame.height() as usize / 2) * frame.stride(0);
        (0..frame.width() as usize)
            .filter(|column| frame.data(0)[middle + column * 4] == 255)
            .collect()
    }

    #[test]
    fn a_window_widened_during_a_recording_keeps_its_shape() {
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 200, 200, 30);
        let mut scaler = None;
        let frame = fit_pipewire_frame(white_frame(400, 200), &mut scaler, output).unwrap();
        assert_eq!((frame.width(), frame.height()), (200, 200));
        let rows = white_rows(&frame);
        assert_eq!(
            (rows.first(), rows.last(), rows.len()),
            (Some(&50), Some(&149), 100)
        );
        assert_eq!(white_columns(&frame).len(), 200);
    }

    #[test]
    fn a_window_narrowed_during_a_recording_keeps_its_shape() {
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 540, 900, 30);
        let mut scaler = None;
        let frame = fit_pipewire_frame(white_frame(900, 540), &mut scaler, output).unwrap();
        assert_eq!((frame.width(), frame.height()), (540, 900));
        let rows = white_rows(&frame);
        assert_eq!((rows.first(), rows.len()), (Some(&288), 324));
        assert_eq!(white_columns(&frame).len(), 540);
    }

    #[test]
    fn a_window_frame_at_the_video_size_is_passed_through() {
        let output = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 540, 900, 30);
        let frame = white_frame(540, 900);
        let source = frame.data(0).as_ptr();
        let mut scaler = None;
        let frame = fit_pipewire_frame(frame, &mut scaler, output).unwrap();
        assert_eq!(frame.data(0).as_ptr(), source);
        assert!(scaler.is_none());
    }

    #[test]
    fn fitted_sizes_are_even_and_centred() {
        assert_eq!(fitted_placement(400, 200, 200, 200), (200, 100, 0, 50));
        assert_eq!(fitted_placement(900, 540, 540, 900), (540, 324, 0, 288));
        assert_eq!(fitted_placement(541, 901, 540, 900), (540, 898, 0, 1));
    }

    #[test]
    fn a_window_region_outside_its_buffer_is_dropped_not_fatal() {
        let region = |x: f64, y: f64| {
            Some(CropBounds::new(
                PhysicalPosition::new(x, y),
                PhysicalSize::new(540.0, 900.0),
            ))
        };
        assert!(region_inside(region(1920.0, 0.0), 1920, 1080).is_none());
        assert!(region_inside(region(0.0, 1080.0), 1920, 1080).is_none());
        assert!(region_inside(region(f64::NAN, 0.0), 1920, 1080).is_none());
        assert!(region_inside(region(10.0, 20.0), 1920, 1080).is_some());
        assert!(region_inside(None, 1920, 1080).is_none());
        let read = even_region(region_inside(region(1920.0, 0.0), 1920, 1080), 1920, 1080);
        assert_eq!(pipewire_crop(1920, 1080, read).unwrap(), (0, 0, 1920, 1080));
    }

    #[test]
    fn a_window_region_is_cut_to_even_sizes() {
        let region = |x: f64, y: f64, width: f64, height: f64| {
            Some(CropBounds::new(
                PhysicalPosition::new(x, y),
                PhysicalSize::new(width, height),
            ))
        };
        let size = |crop: Option<CropBounds>| {
            crop.map(|crop| {
                (
                    crop.position().x(),
                    crop.position().y(),
                    crop.size().width(),
                    crop.size().height(),
                )
            })
        };
        assert_eq!(
            size(even_region(region(3.0, 5.0, 541.0, 901.0), 1920, 1080)),
            Some((3.0, 5.0, 540.0, 900.0))
        );
        assert_eq!(size(even_region(None, 1920, 1080)), None);
        assert_eq!(
            size(even_region(None, 541, 901)),
            Some((0.0, 0.0, 540.0, 900.0))
        );
    }

    #[test]
    fn a_window_frame_keeps_its_own_size_and_colours() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRZ, 3, 2);
        let stride = frame.stride(0);
        for y in 0..2usize {
            for x in 0..3usize {
                let offset = y * stride + x * 4;
                frame.data_mut(0)[offset..offset + 4].copy_from_slice(&[
                    10 * x as u8,
                    20,
                    30 + y as u8,
                    0,
                ]);
            }
        }
        let mut scaler = None;
        let frame = prepare_pipewire_frame(frame, &mut scaler, native_size_video_info()).unwrap();
        assert!(scaler.is_none(), "a frame at its own size needs no scaler");
        let rgb = bgrz_frame_to_rgb(&frame).unwrap();
        assert_eq!(rgb.dimensions(), (3, 2));
        assert_eq!(rgb.get_pixel(2, 1).0, [31, 20, 20]);
        assert_eq!(rgb.get_pixel(0, 0).0, [30, 20, 0]);
    }

    #[test]
    fn frames_in_other_formats_are_not_misread() {
        let frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGB24, 2, 2);
        assert!(bgrz_frame_to_rgb(&frame).is_err());
    }
}
