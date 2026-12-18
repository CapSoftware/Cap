use super::cadence::FrameCadenceGate;
use super::linux_dmabuf_import;
use super::linux_shm::{self, SharedMapping, ShmSegment};
use super::*;
use crate::cursor::wayland::{WaylandCursorImage, WaylandCursorSample, WaylandCursorSender};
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
    Rectangle,
};
use x11rb::rust_connection::RustConnection;

mod frame_scaler;
mod pactl_subscribe;
mod portal_grants;
pub mod xfwm;

pub(crate) fn wayland_share_cancelled(error: &anyhow::Error) -> bool {
    portal_grants::cancelled(error)
}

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
    /// Capture in helper processes with a live standby (protected recording).
    protected: bool,
}

impl VideoSourceConfig {
    pub(crate) fn video_info(&self) -> VideoInfo {
        self.video_info
    }

    /// Captured in helper processes (protected recording).
    pub(crate) fn protected(&self) -> bool {
        self.protected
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

pub(crate) struct WaylandInputConfig {
    fd: OwnedFd,
    pub(crate) node_id: u32,
    pub(crate) fps: u32,
    pub(crate) crop_bounds: Option<CropBounds>,
    pub(crate) window: bool,
    portal_session: WaylandPortalSession,
    /// Where the portal's cursor metadata goes; `Some` only when the portal
    /// sends the cursor as metadata, so the video has none drawn in.
    pub(crate) cursor: Option<WaylandCursorSender>,
}

struct WaylandPortalSession {
    session: Arc<Session<'static, Screencast<'static>>>,
    /// Set for a protected recording: a portal that never confirms the close
    /// must not keep the recording open, so after the bounded wait the close
    /// counts as done.
    finish_on_timeout: Arc<AtomicBool>,
    pending_start: Option<ashpd::zbus::Proxy<'static>>,
    close_on_drop: Option<tokio::sync::oneshot::Sender<Option<ashpd::zbus::Proxy<'static>>>>,
}

impl Drop for WaylandPortalSession {
    fn drop(&mut self) {
        if let Some(close) = self.close_on_drop.take() {
            let _ = close.send(self.pending_start.take());
        }
    }
}

impl WaylandPortalSession {
    fn new(session: Session<'static, Screencast<'static>>) -> Self {
        let session = Arc::new(session);
        let finish_on_timeout = Arc::new(AtomicBool::new(false));
        let (close_on_drop, dropped) =
            tokio::sync::oneshot::channel::<Option<ashpd::zbus::Proxy<'static>>>();
        let close = {
            let session = session.clone();
            let finish_on_timeout = finish_on_timeout.clone();
            async move {
                // GNOME can leave the chooser alive and crash on the next Start
                // if its session disappears before the outstanding request.
                if let Ok(Some(request)) = dropped.await {
                    let close = request.call::<_, _, ()>("Close", &());
                    if !matches!(
                        tokio::time::timeout(Duration::from_secs(3), close).await,
                        Ok(Ok(()))
                    ) {
                        tracing::warn!("Screen share request closure was not acknowledged");
                    }
                }
                let failure = match tokio::time::timeout(Duration::from_secs(3), session.close())
                    .await
                {
                    Ok(Ok(())) => return Ok(()),
                    Ok(Err(error)) => error,
                    Err(_) => {
                        return match portal_close_confirmed(
                            PortalCloseFailure::TimedOut,
                            wayland_compositor_alive(),
                        ) {
                            Some(reason) => {
                                tracing::info!(
                                    reason,
                                    "Wayland screen capture portal session counted as closed"
                                );
                                Ok(())
                            }
                            None if finish_on_timeout.load(Ordering::Acquire) => {
                                tracing::warn!(
                                    "Wayland screen capture portal did not confirm the close; finishing the recording"
                                );
                                Ok(())
                            }
                            None => Err(anyhow!(
                                "Wayland screen capture portal session close timed out"
                            )),
                        };
                    }
                };
                let kind = portal_method_error(&failure)
                    .map_or(PortalCloseFailure::Other, PortalCloseFailure::Method);
                if let Some(reason) = portal_close_confirmed(kind, wayland_compositor_alive()) {
                    tracing::info!(
                        reason,
                        "Wayland screen capture portal session counted as closed"
                    );
                    return Ok(());
                }
                if finish_on_timeout.load(Ordering::Acquire) {
                    tracing::warn!(error = %failure, "Wayland screen capture portal did not close the session; finishing the recording");
                    return Ok(());
                }
                Err(failure).context("close Wayland screen capture portal session")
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
            finish_on_timeout,
            pending_start: None,
            close_on_drop: Some(close_on_drop),
        }
    }

    async fn start(
        &mut self,
        proxy: &Screencast<'static>,
    ) -> anyhow::Result<ashpd::desktop::screencast::Streams> {
        use ashpd::desktop::Response;
        use ashpd::zbus::{
            Proxy,
            zvariant::{OwnedObjectPath, Value},
        };

        // ashpd returns the Request only after the user answers. Subscribe
        // before Start so even a restored share can answer immediately.
        let connection = proxy.connection();
        let sender = connection
            .unique_name()
            .context("Missing portal connection name")?
            .as_str()
            .trim_start_matches(':')
            .replace('.', "_");
        let token = format!("cap_{}", uuid::Uuid::new_v4().simple());
        let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let request = Proxy::new(
            connection,
            "org.freedesktop.portal.Desktop",
            path.clone(),
            "org.freedesktop.portal.Request",
        )
        .await?;
        let mut responses = request.receive_signal("Response").await?;
        let options =
            std::collections::HashMap::from([("handle_token", Value::from(token.as_str()))]);
        self.pending_start = Some(request.clone());
        let actual: OwnedObjectPath = proxy
            .call("Start", &(self.session.as_ref(), "", options))
            .await
            .context("start Wayland screen capture portal request")?;
        anyhow::ensure!(
            actual.as_str() == path,
            "Unexpected screen share request path"
        );
        let message = responses
            .next()
            .await
            .context("Missing screen share response")?;
        self.pending_start = None;
        match message
            .body()
            .deserialize::<Response<ashpd::desktop::screencast::Streams>>()?
        {
            Response::Ok(streams) => Ok(streams),
            Response::Err(error @ ashpd::desktop::ResponseError::Cancelled) => {
                Err(ashpd::Error::Response(error))
                    .context("Wayland screen capture portal request was cancelled")
            }
            Response::Err(error) => Err(ashpd::Error::Response(error).into()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum PortalCloseFailure<'a> {
    Method(&'a str),
    TimedOut,
    Other,
}

/// Whether a portal session close that failed still counts as closed, and
/// why. A session the portal no longer knows, or a portal service that has
/// left the bus, cannot be casting. A slow portal might be, unless the
/// compositor it casts from is gone too, as at logout. Anything else stays
/// unconfirmed.
fn portal_close_confirmed(
    failure: PortalCloseFailure<'_>,
    compositor_alive: bool,
) -> Option<&'static str> {
    match failure {
        PortalCloseFailure::Method(
            "org.freedesktop.DBus.Error.UnknownObject" | "org.freedesktop.DBus.Error.UnknownMethod",
        ) => Some("the portal no longer has the session"),
        PortalCloseFailure::Method(
            "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.Disconnected",
        ) => Some("the portal service is gone"),
        PortalCloseFailure::Method("org.freedesktop.DBus.Error.NoReply") if !compositor_alive => {
            Some("the portal did not reply and the compositor is gone")
        }
        PortalCloseFailure::TimedOut if !compositor_alive => {
            Some("the close timed out and the compositor is gone")
        }
        _ => None,
    }
}

fn portal_method_error(error: &ashpd::Error) -> Option<&str> {
    let error = match error {
        ashpd::Error::Portal(ashpd::PortalError::ZBus(error)) | ashpd::Error::Zbus(error) => error,
        _ => return None,
    };
    match error {
        ashpd::zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
        _ => None,
    }
}

/// Whether the Wayland compositor this process casts from still accepts
/// connections. Unknown counts as alive.
fn wayland_compositor_alive() -> bool {
    compositor_socket_alive(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    )
}

fn compositor_socket_alive(
    display: Option<&std::ffi::OsStr>,
    runtime_dir: Option<&std::ffi::OsStr>,
) -> bool {
    let Some(display) = display else {
        return true;
    };
    let socket = std::path::Path::new(display);
    let socket = if socket.is_absolute() {
        socket.to_path_buf()
    } else {
        let Some(runtime_dir) = runtime_dir else {
            return true;
        };
        std::path::Path::new(runtime_dir).join(socket)
    };
    // Only a socket nobody listens on, or one that is not there, means the
    // compositor is gone; any other failure (permissions, no free file
    // descriptors) says nothing about it.
    match std::os::unix::net::UnixStream::connect(socket) {
        Ok(_) => true,
        Err(error) => !matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
        ),
    }
}

#[cfg(test)]
mod portal_close_tests {
    use super::{PortalCloseFailure, compositor_socket_alive, portal_close_confirmed};

    #[test]
    fn only_a_gone_portal_or_a_gone_compositor_confirms_a_failed_close() {
        let method = PortalCloseFailure::Method;
        for compositor_alive in [true, false] {
            for name in [
                "org.freedesktop.DBus.Error.UnknownObject",
                "org.freedesktop.DBus.Error.UnknownMethod",
                "org.freedesktop.DBus.Error.ServiceUnknown",
                "org.freedesktop.DBus.Error.Disconnected",
            ] {
                assert!(
                    portal_close_confirmed(method(name), compositor_alive).is_some(),
                    "{name} compositor_alive={compositor_alive}"
                );
            }
            assert!(
                portal_close_confirmed(
                    method("org.freedesktop.DBus.Error.Failed"),
                    compositor_alive
                )
                .is_none()
            );
            assert!(portal_close_confirmed(PortalCloseFailure::Other, compositor_alive).is_none());
        }
        for slow in [
            method("org.freedesktop.DBus.Error.NoReply"),
            PortalCloseFailure::TimedOut,
        ] {
            assert!(
                portal_close_confirmed(slow, true).is_none(),
                "a slow portal on a live compositor stays unconfirmed: {slow:?}"
            );
            assert!(
                portal_close_confirmed(slow, false).is_some(),
                "a slow portal with the compositor gone is closed: {slow:?}"
            );
        }
    }

    #[test]
    fn a_compositor_is_gone_only_when_its_socket_refuses_connections() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().as_os_str();
        let display = std::ffi::OsStr::new("wayland-test");
        let listener =
            std::os::unix::net::UnixListener::bind(dir.path().join("wayland-test")).unwrap();
        assert!(compositor_socket_alive(Some(display), Some(runtime)));
        let absolute = dir.path().join("wayland-test");
        assert!(compositor_socket_alive(Some(absolute.as_os_str()), None));
        drop(listener);
        assert!(!compositor_socket_alive(Some(display), Some(runtime)));
        assert!(!compositor_socket_alive(
            Some(std::ffi::OsStr::new("wayland-none")),
            Some(runtime)
        ));
        assert!(
            compositor_socket_alive(None, Some(runtime)),
            "no display: unknown counts as alive"
        );
        assert!(
            compositor_socket_alive(Some(display), None),
            "no runtime dir: unknown counts as alive"
        );
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"").unwrap();
        assert!(
            compositor_socket_alive(Some(file.join("wayland-0").as_os_str()), None),
            "any other connect error says nothing: unknown counts as alive"
        );
    }
}

pub struct VideoSource {
    info: VideoInfo,
    stop_token: CancellationToken,
}

impl ScreenCaptureConfig<X11Capture> {
    pub async fn to_sources(
        &self,
    ) -> anyhow::Result<(VideoSourceConfig, Option<SystemAudioSourceConfig>)> {
        self.to_sources_with_wayland_cursor(None)
            .await
            .map(|(video, system_audio, _)| (video, system_audio))
    }

    /// [`Self::to_sources`], and on Wayland, when `cursor` is given and the
    /// portal can send the cursor as metadata, the cursor goes to `cursor`
    /// instead of into the video. The `bool` says whether it does.
    pub async fn to_sources_with_wayland_cursor(
        &self,
        cursor: Option<WaylandCursorSender>,
    ) -> anyhow::Result<(VideoSourceConfig, Option<SystemAudioSourceConfig>, bool)> {
        self.to_sources_with_portal(cursor, None).await
    }

    pub(crate) async fn to_sources_with_portal(
        &self,
        cursor: Option<WaylandCursorSender>,
        portal: Option<WaylandPortalCapture>,
    ) -> anyhow::Result<(VideoSourceConfig, Option<SystemAudioSourceConfig>, bool)> {
        let mut cursor_track = false;
        let source = if portal.is_some() || prefers_wayland_portal() {
            let (video_info, input) = create_wayland_source_config(self, cursor, portal).await?;
            cursor_track = input.cursor.is_some();
            VideoSourceConfig {
                video_info,
                input: LinuxInputConfig::Wayland(input),
                protected: crate::standby_linux::requested(),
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
                protected: crate::standby_linux::requested(),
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

        Ok((source, system_audio, cursor_track))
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
            LinuxInputConfig::X11(input) if config.protected => {
                ctx.tasks().spawn_thread("x11-capture-helpers", {
                    let stop_token = stop_token.clone();
                    move || {
                        crate::standby_linux::run(
                            crate::standby_linux::HelperSource::X11(input),
                            info,
                            video_tx,
                            stop_token.clone(),
                            health_tx.clone(),
                            move |source, video_tx| match source {
                                crate::standby_linux::HelperSource::X11(input) => {
                                    capture_x11(info, input, video_tx, stop_token, health_tx)
                                }
                                crate::standby_linux::HelperSource::Wayland { .. } => {
                                    unreachable!("X11 capture source")
                                }
                            },
                        )
                    }
                });
            }
            LinuxInputConfig::Wayland(input) if config.protected => {
                let runtime = tokio::runtime::Handle::current();
                ctx.tasks().spawn_thread("wayland-capture-helpers", {
                    let stop_token = stop_token.clone();
                    move || {
                        crate::standby_linux::run(
                            crate::standby_linux::HelperSource::Wayland { input, runtime },
                            info,
                            video_tx,
                            stop_token.clone(),
                            health_tx.clone(),
                            move |source, video_tx| match source {
                                crate::standby_linux::HelperSource::Wayland { input, .. } => {
                                    capture_wayland(info, input, video_tx, stop_token, health_tx)
                                }
                                crate::standby_linux::HelperSource::X11(_) => {
                                    unreachable!("Wayland capture source")
                                }
                            },
                        )
                    }
                });
            }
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

pub(crate) struct WaylandPortalCapture {
    stream: PortalStream,
    fd: OwnedFd,
    portal_session: WaylandPortalSession,
    /// The portal sends the cursor as buffer metadata instead of drawing it.
    cursor_metadata: bool,
}

struct PipewireCaptureState {
    memfd_only: bool,
    format: spa::param::video::VideoInfoRaw,
    scaler: Option<FrameScaler>,
    video_info: VideoInfo,
    crop_bounds: Option<CropBounds>,
    video_crop_meta: bool,
    keep_shape: bool,
    outside_region_logged: bool,
    cursor: Option<WaylandCursorSender>,
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    health_tx: output_pipeline::HealthSender,
    stop_requested: Arc<AtomicBool>,
    fatal_error: Arc<parking_lot::Mutex<Option<String>>>,
    sent: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    rate_limited: Arc<AtomicU64>,
    cursor_only_empty: Arc<AtomicU64>,
    cursor_only_corrupted: Arc<AtomicU64>,
    capture_clock: Instant,
    cadence_gate: FrameCadenceGate,
    /// Reads frames with a GPU-tiled modifier; `None` without a usable EGL.
    importer: Option<linux_dmabuf_import::DmaBufImporter>,
    imported: Vec<u8>,
    /// A capture helper's shared ring: frames are read straight into it.
    slots: Option<Arc<crate::standby_linux::SlotFrames>>,
    /// A capture helper's held frames, while it is the standby.
    hold: Option<Arc<HeldPipewireFrames>>,
    /// A KWin capture helper: what changed in each frame, so the helper
    /// copies only the changed rows into its ring.
    damage: Option<DamageJournal>,
    /// A capture helper's pace, while it is the standby.
    pace: Option<Arc<crate::standby_linux::HelperPace>>,
}

impl PipewireCaptureState {
    fn set_fatal_error(&self, error: impl Into<String>) {
        let mut fatal_error = self.fatal_error.lock();
        if fatal_error.is_none() {
            *fatal_error = Some(error.into());
        }
    }
}

pub(crate) async fn request_initial_wayland_share(
    target: &ScreenCaptureTarget,
    show_cursor: bool,
    cursor_track: bool,
    gate: Option<&crate::RecordingStartGate>,
) -> anyhow::Result<Option<WaylandPortalCapture>> {
    let Some(gate) = gate else {
        return Ok(None);
    };
    if matches!(
        target,
        ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
    ) || !prefers_wayland_portal()
    {
        return Ok(None);
    }
    let display = target.display().context("Display not found")?;
    gate.await_portal(open_wayland_portal(
        &LinuxCaptureSource::from_target(target),
        show_cursor,
        cursor_track,
        Some(&display.id()),
        Some(gate),
    ))
    .await
    .map(Some)
}

async fn create_wayland_source_config(
    config: &ScreenCaptureConfig<X11Capture>,
    cursor: Option<WaylandCursorSender>,
    portal: Option<WaylandPortalCapture>,
) -> anyhow::Result<(VideoInfo, WaylandInputConfig)> {
    let portal = match portal {
        Some(portal) => portal,
        None => {
            open_wayland_portal(
                &config.config.linux_source,
                config.config.show_cursor,
                cursor.is_some(),
                Some(&config.config.display),
                None,
            )
            .await?
        }
    };
    record_wayland_share_place(WaylandSharePlace {
        position: portal.stream.position(),
        size: portal.stream.size(),
    });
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

    Ok((
        video_info,
        WaylandInputConfig {
            fd: portal.fd,
            node_id: portal.stream.pipe_wire_node_id(),
            fps: config.config.fps,
            crop_bounds,
            window,
            portal_session: portal.portal_session,
            cursor: cursor.filter(|_| portal.cursor_metadata),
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

/// Where the screen share the portal last started sits on the desktop, in
/// logical points, as the portal reported it (either half may be missing).
/// The app reads it before a recording is armed, so none of its own windows
/// is left on a display that is being recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaylandSharePlace {
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
}

static LAST_WAYLAND_SHARE: std::sync::Mutex<Option<WaylandSharePlace>> =
    std::sync::Mutex::new(None);

fn record_wayland_share_place(place: WaylandSharePlace) {
    if let Ok(mut last) = LAST_WAYLAND_SHARE.lock() {
        *last = Some(place);
    }
}

/// The place [`create_wayland_source_config`] last recorded, taken so a later
/// start never reads an earlier share.
pub fn take_wayland_share_place() -> Option<WaylandSharePlace> {
    LAST_WAYLAND_SHARE
        .lock()
        .ok()
        .and_then(|mut last| last.take())
}

/// `cursor_track`: send the cursor as metadata when the portal can, so it
/// is recorded as its own track; otherwise `show_cursor` decides.
async fn open_wayland_portal(
    source: &LinuxCaptureSource,
    show_cursor: bool,
    cursor_track: bool,
    display: Option<&DisplayId>,
    gate: Option<&crate::RecordingStartGate>,
) -> anyhow::Result<WaylandPortalCapture> {
    let proxy: Screencast<'static> = Screencast::new()
        .await
        .context("connect to XDG Desktop Portal ScreenCast")?;
    let cursor_mode = portal_cursor_mode(&proxy, show_cursor, cursor_track).await;
    let capture = portal_grants::open(&proxy, source, cursor_mode, display, gate).await?;
    if wait_for_share_transition(source, std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref()) {
        // Hyprland can still be expanding the adjacent tile 630 ms after its chooser closes.
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    Ok(capture)
}

fn wait_for_share_transition(source: &LinuxCaptureSource, desktops: Option<&str>) -> bool {
    matches!(
        source,
        LinuxCaptureSource::Display | LinuxCaptureSource::Area
    ) && desktops.is_some_and(|names| {
        names
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("Hyprland"))
    })
}

async fn request_wayland_portal(
    proxy: &Screencast<'static>,
    source: &LinuxCaptureSource,
    cursor_mode: CursorMode,
    restore_token: Option<&str>,
    persist_mode: PersistMode,
    gate: Option<&crate::RecordingStartGate>,
) -> anyhow::Result<(WaylandPortalCapture, Option<String>)> {
    if let Some(gate) = gate {
        gate.set_share_granted(false);
    }
    let session = proxy
        .create_session()
        .await
        .context("create XDG Desktop Portal ScreenCast session")?;
    let mut portal_session = WaylandPortalSession::new(session);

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
        .context("select Wayland screen capture source")?
        .response()
        .context("Wayland screen capture source selection")?;

    let response = portal_session.start(proxy).await?;
    if let Some(gate) = gate {
        gate.set_share_granted(true);
    }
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
            cursor_metadata: cursor_mode == CursorMode::Metadata,
        },
        response.restore_token().map(str::to_string),
    ))
}

/// The cursor mode Cap asks the portal for. Only a cursor track reads the
/// portal's modes; everything else asks as before.
async fn portal_cursor_mode(
    proxy: &Screencast<'static>,
    show_cursor: bool,
    cursor_track: bool,
) -> CursorMode {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let measured = cursor_metadata_desktop(desktop.as_deref());
    if cursor_track && !measured {
        tracing::info!(
            ?desktop,
            "keeping the cursor drawn into the video on this desktop"
        );
    }
    let metadata_available = cursor_track
        && measured
        && match proxy.available_cursor_modes().await {
            Ok(modes) => {
                tracing::info!(?modes, "screen capture portal cursor modes");
                modes.contains(CursorMode::Metadata)
            }
            Err(error) => {
                tracing::warn!(%error, "could not read the portal's cursor modes");
                false
            }
        };
    wayland_cursor_mode(show_cursor, metadata_available)
}

/// Desktops whose portals were measured sending the cursor as metadata. Every
/// other desktop keeps the cursor drawn into the video, as before: a portal
/// that lists metadata but never sends it would leave a recording with no
/// cursor at all.
fn cursor_metadata_desktop(xdg_current_desktop: Option<&str>) -> bool {
    xdg_current_desktop.is_some_and(|desktops| {
        desktops
            .split(':')
            .any(|desktop| desktop == "GNOME" || desktop == "KDE")
    })
}

/// The cursor as metadata when it is recorded as its own track and the
/// portal offers that, else drawn into the video or left out as
/// `show_cursor` says.
fn wayland_cursor_mode(show_cursor: bool, metadata_available: bool) -> CursorMode {
    if metadata_available {
        CursorMode::Metadata
    } else if show_cursor {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    }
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

static SEPARATE_MONITOR_PAINT: AtomicBool = AtomicBool::new(false);

pub struct SeparateMonitorPaint(());

impl SeparateMonitorPaint {
    pub fn acquire() -> anyhow::Result<Self> {
        anyhow::ensure!(
            !SEPARATE_MONITOR_PAINT.swap(true, Ordering::AcqRel),
            "Another capture already requires a separate monitor paint"
        );
        Ok(Self(()))
    }
}

impl Drop for SeparateMonitorPaint {
    fn drop(&mut self) {
        SEPARATE_MONITOR_PAINT.store(false, Ordering::Release);
    }
}

#[test]
fn separate_monitor_paint_is_exclusive_and_released_with_its_guard() {
    let first = SeparateMonitorPaint::acquire().unwrap();
    assert!(SeparateMonitorPaint::acquire().is_err());
    assert!(SEPARATE_MONITOR_PAINT.load(Ordering::Acquire));
    drop(first);
    assert!(!SEPARATE_MONITOR_PAINT.load(Ordering::Acquire));
    assert!(SeparateMonitorPaint::acquire().is_ok());
}

fn capture_wayland(
    video_info: VideoInfo,
    input: WaylandInputConfig,
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
) -> anyhow::Result<()> {
    let WaylandInputConfig {
        fd,
        node_id,
        fps,
        crop_bounds,
        window,
        portal_session: _portal_session,
        cursor,
    } = input;
    capture_pipewire_node(
        video_info,
        PipewireNodeInput {
            memfd_only: !window && SEPARATE_MONITOR_PAINT.load(Ordering::Acquire),
            fd,
            node_id,
            fps,
            crop_bounds,
            video_crop_meta: window,
            keep_shape: window,
            cursor,
            liveness: None,
            slots: None,
            hold: None,
            pace: None,
        },
        video_tx,
        stop_token,
        health_tx,
    )
}

impl WaylandInputConfig {
    /// Whether frames must arrive as shared memory, as [`capture_wayland`]
    /// decides it.
    pub(crate) fn memfd_only(&self) -> bool {
        !self.window && SEPARATE_MONITOR_PAINT.load(Ordering::Acquire)
    }

    /// A protected recording finishes even if the portal never confirms
    /// that the share closed.
    pub(crate) fn finish_close_on_timeout(&self) {
        self.portal_session
            .finish_on_timeout
            .store(true, Ordering::Release);
    }

    /// Opens another PipeWire remote on this share's portal session, for a
    /// capture helper. It asks the portal nothing the user sees.
    pub(crate) fn remote_opener(
        &self,
    ) -> impl std::future::Future<Output = anyhow::Result<OwnedFd>> + Send + 'static {
        let session = self.portal_session.session.clone();
        async move {
            let proxy: Screencast<'static> = Screencast::new()
                .await
                .context("connect to XDG Desktop Portal ScreenCast")?;
            proxy
                .open_pipe_wire_remote(&session)
                .await
                .context("open PipeWire remote for a capture helper")
        }
    }
}

/// A capture helper's X11 capture: the same loop the app runs in process.
pub(crate) fn capture_x11_for_helper(
    video_info: VideoInfo,
    input: X11InputConfig,
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
    helper: X11HelperCapture,
) -> anyhow::Result<()> {
    capture_x11_ticking(
        video_info,
        input,
        video_tx,
        stop_token,
        health_tx,
        Some(helper),
    )
}

/// What a capture helper adds to X11 capture.
pub(crate) struct X11HelperCapture {
    /// Stamped each capture tick, so the helper can show capture runs.
    pub(crate) liveness: Arc<AtomicU64>,
    /// Shared-memory frames the standby may keep at once.
    pub(crate) publish_slots: usize,
    /// The helper's ring, for frames the X server writes straight into it.
    pub(crate) ring: Arc<crate::standby_linux::SlotFrames>,
    /// A standby skips the readback of paced frames.
    pub(crate) pace: Arc<crate::standby_linux::HelperPace>,
}

/// A capture helper's stream with no frame for `RELINK_AFTER` is unlinked
/// and linked again; the wait doubles up to `RELINK_MAX` while it stays
/// silent.
const RELINK_AFTER: Duration = Duration::from_secs(1);
const RELINK_MAX: Duration = Duration::from_secs(8);
/// How long both links stay down, so the producer sees none at all.
const RELINK_DOWN: Duration = Duration::from_millis(150);
/// A frame this soon after a relink is the producer's first frame of the
/// new link, not a sign that frames flow again.
const RELINK_SETTLE: Duration = Duration::from_millis(500);

/// When a capture helper relinks its silent stream (GNOME only).
///
/// Mutter can stop filling a screencast stream for good: it has no free
/// buffer, so it starts no PipeWire cycle, so no buffer comes back. A link
/// does not show this apart from a still screen, since Mutter sends frames
/// only when the screen changes. Both helpers see the same frames, so both
/// unlink in the same tick; with no link left Mutter drops its buffers, and
/// the next link gets fresh ones. On a still screen this costs one new frame
/// per relink.
struct SilentRelink {
    wait: Duration,
    seen: u64,
    relinked: Option<u64>,
}

impl SilentRelink {
    fn for_session() -> Option<Self> {
        std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|desktop| {
                desktop
                    .split(':')
                    .any(|part| part.eq_ignore_ascii_case("GNOME"))
            })
            .then(Self::new)
    }

    fn new() -> Self {
        Self {
            wait: RELINK_AFTER,
            seen: 0,
            relinked: None,
        }
    }

    /// Whether to relink now, given when the stream last had a buffer
    /// (`arrived_ns`, 0 for never) and the time (`now_ns`).
    fn due(&mut self, arrived_ns: u64, now_ns: u64) -> bool {
        if arrived_ns != self.seen {
            self.seen = arrived_ns;
            let after_relink = self
                .relinked
                .is_some_and(|at| arrived_ns < at + RELINK_SETTLE.as_nanos() as u64);
            if !after_relink {
                self.wait = RELINK_AFTER;
            }
        }
        if arrived_ns == 0 {
            return false;
        }
        let wait = self.wait.as_nanos() as u64;
        let since = |at: u64| now_ns.saturating_sub(at);
        if since(arrived_ns) < wait || self.relinked.is_some_and(|at| since(at) < wait) {
            return false;
        }
        self.relinked = Some(now_ns);
        self.wait = (self.wait * 2).min(RELINK_MAX);
        true
    }
}

/// Unlinks the stream, keeps it unlinked for `RELINK_DOWN`, and links it to
/// the same node with the same formats.
fn relink_pipewire_stream(
    thread_loop: &pw::thread_loop::ThreadLoopBox,
    stream: &pw::stream::StreamBox,
    node_id: u32,
    params: &mut [&spa::pod::Pod],
) -> anyhow::Result<()> {
    let lock = || {
        // SAFETY: the loop runs until this capture ends, after this returns.
        unsafe { pw::sys::pw_thread_loop_lock(thread_loop.as_raw_ptr()) };
    };
    let unlock = || {
        // SAFETY: locked just before on this thread.
        unsafe { pw::sys::pw_thread_loop_unlock(thread_loop.as_raw_ptr()) };
    };
    lock();
    let disconnected = stream.disconnect();
    unlock();
    disconnected.context("unlink the PipeWire screen capture stream")?;
    std::thread::sleep(RELINK_DOWN);
    lock();
    let connected = stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        params,
    );
    unlock();
    connected.context("link the PipeWire screen capture stream again")?;
    Ok(())
}

/// Buffers a stream needs before its standby may keep `depth` of them: as
/// many again for the producer and the active helper, plus two. With a
/// standby keeping 6 of GNOME's 8, a helper lost in the middle of a frame
/// could leave Mutter's stream with no free buffer for good; keeping none,
/// it never did in the same runs.
fn hold_pool(depth: usize) -> usize {
    depth * 2 + 2
}

/// A standby capture helper's newest frames, kept in their PipeWire buffers
/// instead of copied, and read into the helper's ring when it is promoted.
pub(crate) struct HeldPipewireFrames {
    on_held: Box<dyn Fn(u64) + Send + Sync>,
    /// The standby's ring depth (`standby::ring_depth`).
    ring_depth: usize,
    /// Set while capture runs. Promotion holds it, so capture cannot stop
    /// while held buffers are read.
    capture: std::sync::Mutex<Option<HeldCapture>>,
    held: std::sync::Mutex<HeldList>,
    holding: AtomicBool,
    first_read: AtomicBool,
}

struct HeldCapture {
    thread_loop: *mut pw::sys::pw_thread_loop,
    stream: *mut pw::sys::pw_stream,
    video_info: VideoInfo,
    keep_shape: bool,
    slots: Option<Arc<crate::standby_linux::SlotFrames>>,
}

// SAFETY: the loop and stream are only used under the PipeWire thread loop's
// lock, and only while capture runs (`HeldPipewireFrames::capture`).
unsafe impl Send for HeldCapture {}

#[derive(Default)]
struct HeldList {
    frames: std::collections::VecDeque<HeldBuffer>,
    /// Buffers the stream has: a held buffer is one the producer cannot fill.
    buffers: usize,
}

struct HeldBuffer {
    raw: std::ptr::NonNull<pw::sys::pw_buffer>,
    captured_at: Instant,
    crop_bounds: Option<CropBounds>,
    format: spa::param::video::VideoInfoRaw,
}

// SAFETY: a held buffer is only touched under the thread loop's lock.
unsafe impl Send for HeldBuffer {}

impl HeldPipewireFrames {
    /// `on_held` hears the capture time of each frame held.
    pub(crate) fn new(on_held: Box<dyn Fn(u64) + Send + Sync>, ring_depth: usize) -> Self {
        Self {
            on_held,
            ring_depth,
            capture: std::sync::Mutex::new(None),
            held: std::sync::Mutex::new(HeldList::default()),
            holding: AtomicBool::new(true),
            first_read: AtomicBool::new(false),
        }
    }

    fn holding(&self) -> bool {
        self.holding.load(Ordering::Acquire)
    }

    /// Whether the first frame was read already; marks it read.
    fn first_read(&self) -> bool {
        self.first_read.swap(true, Ordering::AcqRel)
    }

    fn list(&self) -> std::sync::MutexGuard<'_, HeldList> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Frames to hold: the standby's ring depth, from a pool of at least
    /// `hold_pool` buffers. A stream with fewer buffers holds none: the
    /// standby copies its frames instead, so a promotion still has the whole
    /// ring.
    fn depth(&self) -> usize {
        if self.list().buffers >= hold_pool(self.ring_depth) {
            self.ring_depth
        } else {
            0
        }
    }

    /// Holds a frame; returns the buffers it replaced, to give back.
    fn push(&self, frame: HeldBuffer) -> Vec<std::ptr::NonNull<pw::sys::pw_buffer>> {
        let at = crate::standby_linux::instant_to_ns(frame.captured_at);
        let depth = self.depth();
        let mut list = self.list();
        list.frames.push_back(frame);
        let mut replaced = Vec::new();
        while list.frames.len() > depth {
            if let Some(old) = list.frames.pop_front() {
                replaced.push(old.raw);
            }
        }
        drop(list);
        (self.on_held)(at);
        replaced
    }

    /// Buffers the stream has now.
    pub(crate) fn buffer_count(&self) -> usize {
        self.list().buffers
    }

    fn added_buffer(&self) {
        self.list().buffers += 1;
    }

    /// The stream dropped a buffer (renegotiation or stop): never touch it.
    fn removed_buffer(&self, raw: *mut pw::sys::pw_buffer) {
        let mut list = self.list();
        list.buffers = list.buffers.saturating_sub(1);
        list.frames.retain(|frame| frame.raw.as_ptr() != raw);
    }

    fn open(&self, capture: HeldCapture) {
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = Some(capture);
    }

    /// Capture is stopping: held buffers die with the stream.
    fn close(&self) {
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.list().frames.clear();
    }

    /// The helper was promoted: stop holding, and read the held frames
    /// captured after `after_ns` (monotonic ns), oldest first, giving every
    /// held buffer back.
    pub(crate) fn activate(&self, after_ns: Option<u64>) -> Vec<(u64, ffmpeg::frame::Video)> {
        let capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        let Some(capture) = capture.as_ref() else {
            self.holding.store(false, Ordering::Release);
            return Vec::new();
        };
        // SAFETY: the loop runs while `capture` is set, and `capture` stays
        // set while this guard lives. The lock keeps the stream's callbacks
        // out while its buffers are read and given back.
        unsafe { pw::sys::pw_thread_loop_lock(capture.thread_loop) };
        let held = std::mem::take(&mut self.list().frames);
        self.holding.store(false, Ordering::Release);
        let mut scaler = None;
        let mut frames = Vec::new();
        for frame in held {
            let at = crate::standby_linux::instant_to_ns(frame.captured_at);
            let mut buffer = RawPipewireBuffer(frame.raw);
            if after_ns.is_none_or(|after| at > after)
                && let Some(data) = buffer.datas_mut().first_mut()
            {
                let read = frame_from_pipewire_data(
                    data,
                    frame.format,
                    frame.crop_bounds,
                    capture.slots.as_deref(),
                )
                .and_then(|raw_frame| {
                    raw_frame
                        .map(|raw_frame| {
                            if capture.keep_shape {
                                fit_pipewire_frame(raw_frame, &mut scaler, capture.video_info)
                            } else {
                                prepare_pipewire_frame(raw_frame, &mut scaler, capture.video_info)
                            }
                        })
                        .transpose()
                });
                match read {
                    Ok(Some(video)) => frames.push((at, video)),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "Could not read a held frame"),
                }
            }
            // SAFETY: the buffer came from this stream and is still its own
            // (`removed_buffer` drops the ones it takes back).
            unsafe { pw::sys::pw_stream_queue_buffer(capture.stream, frame.raw.as_ptr()) };
        }
        // SAFETY: locked above on this thread.
        unsafe { pw::sys::pw_thread_loop_unlock(capture.thread_loop) };
        frames
    }
}

/// What a capture helper needs to read a portal stream.
pub(crate) struct HelperPipewireInput {
    pub(crate) fd: OwnedFd,
    pub(crate) node_id: u32,
    pub(crate) fps: u32,
    pub(crate) crop_bounds: Option<CropBounds>,
    pub(crate) window: bool,
    pub(crate) memfd_only: bool,
    pub(crate) cursor: Option<WaylandCursorSender>,
    pub(crate) liveness: Option<Arc<AtomicU64>>,
    /// The helper's shared ring, for frames written where the recording reads them.
    pub(crate) slots: Option<Arc<crate::standby_linux::SlotFrames>>,
    /// Where a standby keeps its frames uncopied.
    pub(crate) hold: Option<Arc<HeldPipewireFrames>>,
    /// A standby gives paced frames straight back.
    pub(crate) pace: Option<Arc<crate::standby_linux::HelperPace>>,
}

/// A capture helper's PipeWire capture: the same stream the app reads in
/// process, set up the way [`capture_wayland`] sets it up.
pub(crate) fn capture_pipewire_for_helper(
    video_info: VideoInfo,
    input: HelperPipewireInput,
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
) -> anyhow::Result<()> {
    capture_pipewire_node(
        video_info,
        PipewireNodeInput {
            memfd_only: input.memfd_only,
            fd: input.fd,
            node_id: input.node_id,
            fps: input.fps,
            crop_bounds: input.crop_bounds,
            video_crop_meta: input.window,
            keep_shape: input.window,
            cursor: input.cursor,
            liveness: input.liveness,
            slots: input.slots,
            hold: input.hold,
            pace: input.pace,
        },
        video_tx,
        stop_token,
        health_tx,
    )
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
        ..
    } = open_wayland_portal(&LinuxCaptureSource::Window { id }, false, false, None, None).await?;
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

/// How long a kept screen share approval gets to restore before Cap gives it
/// up: restoring answers at once, so anything longer is the desktop's share
/// dialog, which a screenshot must never bring up.
const WAYLAND_RESTORE_WAIT: Duration = Duration::from_secs(2);

pub enum WaylandCursorFrame {
    Frame(image::RgbImage),
    NoGrant,
    GrantDropped,
}

pub(crate) async fn capture_wayland_display_frame_with_cursor(
    display: &DisplayId,
) -> anyhow::Result<WaylandCursorFrame> {
    let proxy: Screencast<'static> = Screencast::new()
        .await
        .context("connect to XDG Desktop Portal ScreenCast")?;
    let restored =
        portal_grants::restore_only(&proxy, display, CursorMode::Embedded, WAYLAND_RESTORE_WAIT)
            .await?;
    let WaylandPortalCapture {
        stream,
        fd,
        portal_session,
        ..
    } = match restored {
        portal_grants::Restored::Capture(capture) => capture,
        portal_grants::Restored::NoGrant => return Ok(WaylandCursorFrame::NoGrant),
        portal_grants::Restored::Dropped => return Ok(WaylandCursorFrame::GrantDropped),
    };
    let frame = first_wayland_window_frame(fd, stream.pipe_wire_node_id()).await;
    drop(portal_session);
    Ok(WaylandCursorFrame::Frame(bgrz_frame_to_rgb(&frame?.inner)?))
}

/// `false` when the person declines, or when no approval could be kept for the
/// display they shared (a stream no output can be matched to).
pub async fn ask_wayland_cursor_grant() -> anyhow::Result<bool> {
    let proxy: Screencast<'static> = Screencast::new()
        .await
        .context("connect to XDG Desktop Portal ScreenCast")?;
    match portal_grants::open(
        &proxy,
        &LinuxCaptureSource::Display,
        CursorMode::Embedded,
        None,
        None,
    )
    .await
    {
        Ok(capture) => Ok(portal_grants::kept(&capture, CursorMode::Embedded)),
        Err(error) if portal_grants::cancelled(&error) => Ok(false),
        Err(error) => Err(error),
    }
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
                    memfd_only: false,
                    fd,
                    node_id,
                    fps: WAYLAND_WINDOW_FRAME_FPS,
                    crop_bounds: None,
                    video_crop_meta: true,
                    keep_shape: false,
                    cursor: None,
                    liveness: None,
                    slots: None,
                    hold: None,
                    pace: None,
                },
                video_tx,
                stop,
                health_tx,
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
    memfd_only: bool,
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
    /// Read each buffer's cursor metadata (`SPA_META_Cursor`) into this.
    cursor: Option<WaylandCursorSender>,
    /// Stamped every 10 ms by the PipeWire loop, so a capture helper can
    /// show its capture is still running.
    liveness: Option<Arc<AtomicU64>>,
    /// A capture helper's shared ring: frames are read straight into it.
    slots: Option<Arc<crate::standby_linux::SlotFrames>>,
    /// A capture helper's held frames, while it is the standby.
    hold: Option<Arc<HeldPipewireFrames>>,
    /// A capture helper's pace, while it is the standby.
    pace: Option<Arc<crate::standby_linux::HelperPace>>,
}

fn capture_pipewire_node(
    video_info: VideoInfo,
    input: PipewireNodeInput,
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
) -> anyhow::Result<()> {
    let stop_requested = Arc::new(AtomicBool::new(false));
    let fatal_error = Arc::new(parking_lot::Mutex::new(None));
    let sent = Arc::new(AtomicU64::new(0));
    let dropped = Arc::new(AtomicU64::new(0));
    let rate_limited = Arc::new(AtomicU64::new(0));
    let self_mapped_before = PIPEWIRE_SELF_MAPPED_FRAMES.load(Ordering::Relaxed);
    PIPEWIRE_MAPPING_CHECK_REFUSED.store(false, Ordering::Relaxed);
    let cursor_only_empty = Arc::new(AtomicU64::new(0));
    let cursor_only_corrupted = Arc::new(AtomicU64::new(0));
    let started = Instant::now();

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
        memfd_only: input.memfd_only,
        format: Default::default(),
        scaler: None,
        video_info,
        crop_bounds: input.crop_bounds,
        video_crop_meta: input.video_crop_meta,
        keep_shape: input.keep_shape,
        outside_region_logged: false,
        cursor: input.cursor,
        video_tx,
        health_tx,
        stop_requested: stop_requested.clone(),
        fatal_error: fatal_error.clone(),
        sent: sent.clone(),
        dropped: dropped.clone(),
        rate_limited: rate_limited.clone(),
        cursor_only_empty: cursor_only_empty.clone(),
        cursor_only_corrupted: cursor_only_corrupted.clone(),
        capture_clock: started,
        cadence_gate: FrameCadenceGate::new(1_000_000_000 / i64::from(input.fps.max(1))),
        importer,
        imported: Vec::new(),
        slots: input.slots.clone(),
        hold: input.hold.clone(),
        // Not for a window recording: older KWin reports a window's damage in
        // unscaled window pixels, and a window's damage is the whole window
        // anyway, so a partial copy never helps there.
        damage: input
            .slots
            .as_ref()
            .filter(|_| !input.keep_shape)
            .and_then(|_| DamageJournal::for_session()),
        pace: input.pace.clone(),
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

    // When the stream last had a buffer for us (monotonic ns).
    let arrived = Arc::new(AtomicU64::new(0));
    let arrived_in_process = arrived.clone();
    let relink = input
        .liveness
        .is_some()
        .then(SilentRelink::for_session)
        .flatten();

    let _listener = stream
        .add_local_listener_with_user_data(state)
        .state_changed(|_, state, _, new| {
            if let pw::stream::StreamState::Error(error) = new {
                state.set_fatal_error(format!("PipeWire screen capture stream failed: {error}"));
            }
        })
        .param_changed(|stream, state, id, param| {
            if let Some(damage) = &mut state.damage {
                damage.reset();
            }
            match update_pipewire_format(state, id, param) {
                Ok(PipewireFormatChange::DmaBuf) if state.memfd_only => {
                    state.set_fatal_error("Display capture switched to a shared GPU buffer");
                }
                Ok(change @ (PipewireFormatChange::DmaBuf | PipewireFormatChange::Memory))
                    if state.video_crop_meta || state.cursor.is_some() || state.hold.is_some() =>
                {
                    if let Err(error) = request_buffer_meta(
                        stream,
                        state.video_crop_meta,
                        state.cursor.is_some(),
                        change == PipewireFormatChange::DmaBuf,
                        state.hold.as_ref().map(|hold| hold.ring_depth),
                        state.damage.is_some(),
                    ) {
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
        .add_buffer(|_, state, _| {
            if let Some(hold) = &state.hold {
                hold.added_buffer();
            }
        })
        .remove_buffer(|_, state, buffer| {
            if let Some(hold) = &state.hold {
                hold.removed_buffer(buffer);
            }
        })
        .process(move |stream, state| {
            arrived_in_process.store(crate::standby_linux::mono_now_ns(), Ordering::Release);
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
                    state.stop_requested.store(true, Ordering::Relaxed);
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
    let mut param_bytes = vec![pipewire_format_param(input.fps)?];
    if !input.memfd_only {
        param_bytes.push(pipewire_dmabuf_format_param(input.fps)?);
        param_bytes.extend(imported_params);
    }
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

    let liveness_timer = input.liveness.clone().map(|liveness| {
        let timer = thread_loop.loop_().add_timer(move |_| {
            liveness.store(crate::standby_linux::mono_now_ns(), Ordering::Release);
        });
        let _ = timer.update_timer(
            Some(Duration::from_millis(10)),
            Some(Duration::from_millis(10)),
        );
        timer
    });

    if let Some(hold) = &input.hold {
        hold.open(HeldCapture {
            thread_loop: thread_loop.as_raw_ptr(),
            stream: stream.as_raw_ptr(),
            video_info,
            keep_shape: input.keep_shape,
            slots: input.slots.clone(),
        });
    }

    thread_loop.start();

    let mut relink = relink;
    while !stop_token.is_cancelled() && !stop_requested.load(Ordering::Relaxed) {
        if fatal_error.lock().is_some() {
            break;
        }
        if let Some(relink) = &mut relink
            && relink.due(
                arrived.load(Ordering::Acquire),
                crate::standby_linux::mono_now_ns(),
            )
        {
            tracing::info!("Capture helper stream had no frame for a while; relinking it");
            if let Err(error) =
                relink_pipewire_stream(&thread_loop, &stream, input.node_id, &mut params)
            {
                tracing::warn!(%error, "Could not relink the capture helper stream");
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    stop_requested.store(true, Ordering::Relaxed);
    if let Some(hold) = &input.hold {
        hold.close();
    }
    thread_loop.stop();
    drop(liveness_timer);

    let error = fatal_error.lock().take();
    tracing::info!(
        sent = sent.load(Ordering::Relaxed),
        dropped = dropped.load(Ordering::Relaxed),
        rate_limited = rate_limited.load(Ordering::Relaxed),
        self_mapped = PIPEWIRE_SELF_MAPPED_FRAMES
            .load(Ordering::Relaxed)
            .saturating_sub(self_mapped_before),
        cursor_only_empty = cursor_only_empty.load(Ordering::Relaxed),
        cursor_only_corrupted = cursor_only_corrupted.load(Ordering::Relaxed),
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

/// Asks for each buffer's crop region when `crop`, its cursor when `cursor`,
/// and for DMA-BUFs as [`request_dmabuf_buffers`] does when `dmabuf`.
fn request_buffer_meta(
    stream: &pw::stream::Stream,
    crop: bool,
    cursor: bool,
    dmabuf: bool,
    hold: Option<usize>,
    damage: bool,
) -> anyhow::Result<()> {
    let mut params = Vec::new();
    if damage {
        params.extend(damage_meta_params()?);
    }
    if crop {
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
        params.push(serialize_pod(meta, "PipeWire crop metadata parameter")?);
    }
    if cursor {
        params.push(cursor_meta_param()?);
    }
    if dmabuf || hold.is_some() {
        params.push(buffers_param(dmabuf, hold)?);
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
        .context("ask PipeWire for the screen capture buffer metadata")
}

/// Bytes of cursor metadata holding a `width` x `height` 32-bit image.
fn cursor_meta_size(width: usize, height: usize) -> i32 {
    (std::mem::size_of::<spa::sys::spa_meta_cursor>()
        + std::mem::size_of::<spa::sys::spa_meta_bitmap>()
        + width * height * 4) as i32
}

/// Cursor metadata with room for its image. A range, so the producer's own
/// size (GNOME asks for 384 x 384) is met: a fixed size it does not
/// share leaves the buffers without cursor metadata.
fn cursor_meta_param() -> anyhow::Result<Vec<u8>> {
    let meta = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamMeta,
        spa::param::ParamType::Meta,
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_type,
            spa::pod::Value::Id(spa::utils::Id(spa::sys::SPA_META_Cursor)),
        ),
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_size,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Range {
                    default: cursor_meta_size(256, 256),
                    min: cursor_meta_size(1, 1),
                    max: cursor_meta_size(1024, 1024),
                },
            ))),
        )
    );
    serialize_pod(meta, "PipeWire cursor metadata parameter")
}

/// The cursor one buffer carries, placed in the recorded frame. `size` is the
/// stream's frame size and `crop` the part of it Cap records. An id of 0 means
/// the pointer is off the stream.
fn cursor_sample(
    meta: &spa::buffer::meta::MetaCursor,
    size: spa::utils::Rectangle,
    crop: Option<CropBounds>,
    at: Instant,
) -> WaylandCursorSample {
    if !meta.is_valid() {
        return WaylandCursorSample {
            at,
            position: None,
            image: None,
        };
    }
    let (left, top, width, height) = match crop {
        Some(crop) => (
            crop.position().x(),
            crop.position().y(),
            crop.size().width(),
            crop.size().height(),
        ),
        None => (0.0, 0.0, f64::from(size.width), f64::from(size.height)),
    };
    let position = (width > 0.0 && height > 0.0).then(|| {
        (
            (f64::from(meta.position().x) - left) / width,
            (f64::from(meta.position().y) - top) / height,
        )
    });
    let image = meta.bitmap().and_then(|bitmap| {
        let hotspot = (f64::from(meta.hotspot().x), f64::from(meta.hotspot().y));
        cursor_bitmap_rgba(bitmap).map(|(width, height, rgba)| WaylandCursorImage {
            width,
            height,
            rgba,
            hotspot,
        })
    });
    WaylandCursorSample {
        at,
        position,
        image,
    }
}

/// A cursor bitmap as straight RGBA rows; a 0 x 0 bitmap is the hidden
/// cursor. `None` for a format Cap does not read.
fn cursor_bitmap_rgba(bitmap: &spa::buffer::meta::MetaBitmap) -> Option<(u32, u32, Vec<u8>)> {
    use spa::param::video::VideoFormat;

    let size = bitmap.size();
    if size.width == 0 || size.height == 0 {
        return bitmap.is_valid().then(|| (0, 0, Vec::new()));
    }
    // (byte order of R, G, B, A; whether the fourth byte is padding)
    let format = bitmap.format();
    let (order, opaque): ([usize; 4], bool) = if format == VideoFormat::RGBA {
        ([0, 1, 2, 3], false)
    } else if format == VideoFormat::RGBx {
        ([0, 1, 2, 3], true)
    } else if format == VideoFormat::BGRA {
        ([2, 1, 0, 3], false)
    } else if format == VideoFormat::BGRx {
        ([2, 1, 0, 3], true)
    } else if format == VideoFormat::ARGB {
        ([1, 2, 3, 0], false)
    } else if format == VideoFormat::xRGB {
        ([1, 2, 3, 0], true)
    } else if format == VideoFormat::ABGR {
        ([3, 2, 1, 0], false)
    } else if format == VideoFormat::xBGR {
        ([3, 2, 1, 0], true)
    } else {
        return None;
    };
    let data = bitmap.bitmap_data()?;
    let (width, height) = (size.width as usize, size.height as usize);
    let stride = bitmap.stride().unsigned_abs() as usize;
    if stride < width * 4 || data.len() < stride * height {
        return None;
    }
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in data.chunks(stride).take(height) {
        for pixel in row[..width * 4].chunks_exact(4) {
            rgba.extend_from_slice(&[
                pixel[order[0]],
                pixel[order[1]],
                pixel[order[2]],
                if opaque { 255 } else { pixel[order[3]] },
            ]);
        }
    }
    Some((size.width, size.height, rgba))
}

/// In metadata mode: sends the buffer's cursor to the cursor track, and says
/// whether the buffer carries only that cursor update, so it is no frame.
fn take_cursor_metadata(
    buffer: &mut impl PipewireFrameBuffer,
    state: &PipewireCaptureState,
    crop_bounds: Option<CropBounds>,
) -> bool {
    let Some(cursor) = &state.cursor else {
        return false;
    };
    if let Some(meta) = buffer.find_meta::<spa::buffer::meta::MetaCursor>() {
        let size = state.format.size();
        let mut sample = cursor_sample(meta, size, crop_bounds, Instant::now());
        if state.keep_shape {
            let region = crop_bounds.map_or((size.width, size.height), |crop| {
                (crop.size().width() as u32, crop.size().height() as u32)
            });
            sample.position = sample
                .position
                .map(|position| fitted_cursor_position(position, region, state.video_info));
        }
        let _ = cursor.send(sample);
    }
    let Some(data) = buffer.datas_mut().first() else {
        return false;
    };
    let reason = cursor_only_buffer(
        data.chunk().size(),
        data.chunk().flags(),
        data.type_() == spa::buffer::DataType::DmaBuf,
    );
    match reason {
        Some(CursorOnly::Empty) => state.cursor_only_empty.fetch_add(1, Ordering::Relaxed),
        Some(CursorOnly::Corrupted) => state.cursor_only_corrupted.fetch_add(1, Ordering::Relaxed),
        None => 0,
    };
    reason.is_some()
}

/// Where a place in a window's recorded region lands in the video once
/// [`fit_pipewire_frame`] has fitted the region into it, as a fraction of the
/// video.
fn fitted_cursor_position(
    position: (f64, f64),
    region: (u32, u32),
    output: VideoInfo,
) -> (f64, f64) {
    if output.width == 0
        || output.height == 0
        || region == (output.width, output.height)
        || output.pixel_format != ffmpeg::format::Pixel::BGRZ
    {
        return position;
    }
    let (width, height, x, y) = fitted_placement(region.0, region.1, output.width, output.height);
    (
        (f64::from(x) + position.0 * f64::from(width)) / f64::from(output.width),
        (f64::from(y) + position.1 * f64::from(height)) / f64::from(output.height),
    )
}

#[derive(Debug, PartialEq, Eq)]
enum CursorOnly {
    /// The producer left the frame empty (size 0).
    Empty,
    /// The producer marked the frame corrupted.
    Corrupted,
}

/// A buffer that carries only a cursor update: the producer marks it
/// corrupted (GNOME, KDE and niri do this in metadata mode when only the
/// pointer moved), or leaves a shared-memory frame empty. Its memory holds an
/// older frame, never this one. A DMA-BUF's chunk size may be left unset on a
/// real frame, so an empty DMA-BUF chunk is still read as a frame.
fn cursor_only_buffer(
    chunk_size: u32,
    chunk_flags: spa::buffer::ChunkFlags,
    dmabuf: bool,
) -> Option<CursorOnly> {
    if chunk_flags.contains(spa::buffer::ChunkFlags::CORRUPTED) {
        Some(CursorOnly::Corrupted)
    } else if chunk_size == 0 && !dmabuf {
        Some(CursorOnly::Empty)
    } else {
        None
    }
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
    buffers_param(true, None)
}

/// The Buffers parameter: DMA-BUF data (`dmabuf`) and, for a capture helper
/// whose standby keeps `hold` frames, the pool `hold_pool` asks for. The
/// range starts at 2 so the request never fails a negotiation that works
/// without it.
fn buffers_param(dmabuf: bool, hold: Option<usize>) -> anyhow::Result<Vec<u8>> {
    // The data types always come with the request: a Buffers parameter
    // without them would let a shared-memory stream switch to DMA-BUFs,
    // which are far slower to read on the CPU.
    let types = if dmabuf {
        1 << spa::buffer::DataType::DmaBuf.as_raw()
    } else {
        (1 << spa::buffer::DataType::MemFd.as_raw()) | (1 << spa::buffer::DataType::MemPtr.as_raw())
    };
    let mut properties = vec![spa::pod::Property::new(
        spa::sys::SPA_PARAM_BUFFERS_dataType,
        spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
            spa::utils::ChoiceFlags::empty(),
            spa::utils::ChoiceEnum::Flags {
                default: types,
                flags: vec![types],
            },
        ))),
    )];
    if let Some(depth) = hold {
        let buffers = i32::try_from(hold_pool(depth)).unwrap_or(i32::MAX);
        properties.push(spa::pod::Property::new(
            spa::sys::SPA_PARAM_BUFFERS_buffers,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Range {
                    default: buffers,
                    min: 2,
                    max: buffers.max(16),
                },
            ))),
        ));
    }
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties,
    };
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
    let holding = state.hold.as_ref().is_some_and(|hold| hold.holding());
    if state
        .pace
        .as_ref()
        .is_some_and(|pace| pace.skip_unless_holding(holding))
    {
        // A paced standby gives this frame straight back, after noting what
        // changed in it, so the damage journal has no gap.
        if let Some(damage) = &mut state.damage {
            // SAFETY: the buffer goes back to the stream right after.
            if let Some(raw) = std::ptr::NonNull::new(unsafe { stream.dequeue_raw_buffer() }) {
                damage.record(&RawPipewireBuffer(raw));
                // SAFETY: `raw` came from this stream.
                unsafe { stream.queue_raw_buffer(raw.as_ptr()) };
            }
            return Ok(None);
        }
        drop(stream.dequeue_buffer());
        return Ok(None);
    }
    if let Some(hold) = state.hold.clone()
        && hold.holding()
    {
        return hold_pipewire_frame(stream, state, &hold);
    }
    if state.damage.is_some() {
        return damaged_active_pipewire_frame(stream, state);
    }
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return Ok(None);
    };
    let Some((crop_bounds, captured_at)) = admit_pipewire_buffer(&mut buffer, state)? else {
        return Ok(None);
    };
    send_pipewire_frame(&mut buffer.datas_mut()[0], state, crop_bounds, captured_at)
}

/// What capture reads from a PipeWire buffer, whether the stream gives it
/// back on drop ([`pw::buffer::Buffer`]) or a capture helper holds it.
trait PipewireFrameBuffer {
    fn datas_mut(&mut self) -> &mut [spa::buffer::Data];
    fn find_meta<T: spa::buffer::meta::Metadata>(&self) -> Option<&T>;
}

impl PipewireFrameBuffer for pw::buffer::Buffer<'_> {
    fn datas_mut(&mut self) -> &mut [spa::buffer::Data] {
        pw::buffer::Buffer::datas_mut(self)
    }

    fn find_meta<T: spa::buffer::meta::Metadata>(&self) -> Option<&T> {
        pw::buffer::Buffer::find_meta(self)
    }
}

/// A buffer taken from a stream with `dequeue_raw_buffer`; whoever holds it
/// gives it back with `queue_raw_buffer`.
struct RawPipewireBuffer(std::ptr::NonNull<pw::sys::pw_buffer>);

impl RawPipewireBuffer {
    fn spa(&self) -> *mut spa::sys::spa_buffer {
        // SAFETY: the stream keeps the pw_buffer alive until it is removed.
        unsafe { self.0.as_ref().buffer }
    }
}

impl PipewireFrameBuffer for RawPipewireBuffer {
    fn datas_mut(&mut self) -> &mut [spa::buffer::Data] {
        let buffer = self.spa();
        // SAFETY: as pipewire-rs reads `Buffer::datas_mut`; `Data` is a
        // transparent `spa_data`.
        unsafe {
            if buffer.is_null() || (*buffer).n_datas == 0 || (*buffer).datas.is_null() {
                return &mut [];
            }
            std::slice::from_raw_parts_mut(
                (*buffer).datas.cast::<spa::buffer::Data>(),
                (*buffer).n_datas as usize,
            )
        }
    }

    fn find_meta<T: spa::buffer::meta::Metadata>(&self) -> Option<&T> {
        let buffer = self.spa();
        // SAFETY: as pipewire-rs reads `Buffer::find_meta`.
        unsafe {
            if buffer.is_null() || (*buffer).n_metas == 0 {
                return None;
            }
            let meta = if T::META_TYPE == spa::sys::SPA_META_VideoDamage {
                spa::sys::spa_buffer_find_meta(buffer, T::META_TYPE).cast::<T>()
            } else {
                spa::sys::spa_buffer_find_meta_data(buffer, T::META_TYPE, std::mem::size_of::<T>())
                    .cast::<T>()
            };
            meta.as_ref()
        }
    }
}

/// The checks every frame passes before it is read: its region, cursor
/// metadata, the buffer kind and the frame rate. Returns the region and the
/// capture time of a frame to read.
fn admit_pipewire_buffer(
    buffer: &mut impl PipewireFrameBuffer,
    state: &mut PipewireCaptureState,
) -> anyhow::Result<Option<(Option<CropBounds>, Instant)>> {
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
    if take_cursor_metadata(buffer, state, crop_bounds) {
        return Ok(None);
    }
    let datas = buffer.datas_mut();
    if datas.is_empty() {
        return Ok(None);
    }

    // GNOME can copy the physical display, including the bar, for DMA-BUF.
    // Recheck every frame because the portal can renegotiate during capture.
    if state.memfd_only && datas[0].type_() != spa::buffer::DataType::MemFd {
        bail!("Display capture no longer supplies separate shared-memory frames");
    }
    let captured_at = Instant::now();
    let ticks = i64::try_from(
        captured_at
            .saturating_duration_since(state.capture_clock)
            .as_nanos(),
    )
    .unwrap_or(i64::MAX);
    if !state.cadence_gate.admit(ticks) {
        state.rate_limited.fetch_add(1, Ordering::Relaxed);
        return Ok(None);
    }

    Ok(Some((crop_bounds, captured_at)))
}

/// Whether a frame is a GPU-tiled DMA-BUF only the GPU importer can read.
fn pipewire_frame_tiled(
    data: &spa::buffer::Data,
    format: &spa::param::video::VideoInfoRaw,
) -> bool {
    let modifier = format.modifier();
    data.type_() == spa::buffer::DataType::DmaBuf
        && modifier != linux_dmabuf_import::DRM_FORMAT_MOD_LINEAR
        && modifier != linux_dmabuf_import::DRM_FORMAT_MOD_INVALID
}

/// Reads an admitted frame and sends it on.
fn send_pipewire_frame(
    data: &mut spa::buffer::Data,
    state: &mut PipewireCaptureState,
    crop_bounds: Option<CropBounds>,
    captured_at: Instant,
) -> anyhow::Result<Option<StallSendOutcome>> {
    let raw_frame = if pipewire_frame_tiled(data, &state.format) {
        let Some(importer) = state.importer.as_mut() else {
            bail!("PipeWire screen capture sent a tiled DMA-BUF Cap cannot import");
        };
        imported_pipewire_frame(
            data,
            state.format,
            crop_bounds,
            importer,
            &mut state.imported,
        )?
    } else {
        frame_from_pipewire_data(data, state.format, crop_bounds, state.slots.as_deref())?
    };
    finish_pipewire_frame(raw_frame, state, captured_at)
}

/// Sends a frame read from a PipeWire buffer (`None`: the buffer had none).
fn finish_pipewire_frame(
    raw_frame: Option<ffmpeg::frame::Video>,
    state: &mut PipewireCaptureState,
    captured_at: Instant,
) -> anyhow::Result<Option<StallSendOutcome>> {
    let Some(raw_frame) = raw_frame else {
        return Ok(Some(StallSendOutcome::StalledAndDropped { waited_ms: 0 }));
    };
    let frame = if state.keep_shape {
        fit_pipewire_frame(raw_frame, &mut state.scaler, state.video_info)?
    } else {
        prepare_pipewire_frame(raw_frame, &mut state.scaler, state.video_info)?
    };
    let timestamp = Timestamp::Instant(captured_at);

    Ok(Some(send_with_stall_budget_futures(
        &mut state.video_tx,
        FFmpegVideoFrame {
            inner: frame,
            timestamp,
        },
        "linux-wayland-video",
        &state.health_tx,
    )))
}

/// A standby capture helper's frame: kept in its PipeWire buffer, not
/// copied, until the helper is promoted or a newer frame replaces it.
fn hold_pipewire_frame(
    stream: &pw::stream::Stream,
    state: &mut PipewireCaptureState,
    hold: &HeldPipewireFrames,
) -> anyhow::Result<Option<StallSendOutcome>> {
    // SAFETY: the buffer goes back to the stream below, or when a newer frame
    // replaces it, or when the helper is promoted.
    let Some(raw) = std::ptr::NonNull::new(unsafe { stream.dequeue_raw_buffer() }) else {
        return Ok(None);
    };
    // SAFETY: `raw` came from this stream.
    let give_back = |raw: std::ptr::NonNull<pw::sys::pw_buffer>| unsafe {
        stream.queue_raw_buffer(raw.as_ptr());
    };
    let mut buffer = RawPipewireBuffer(raw);
    // Every buffer the stream hands over goes in the journal, read or not.
    let seq = match &mut state.damage {
        Some(damage) => damage.record(&buffer),
        None => None,
    };
    let admitted = admit_pipewire_buffer(&mut buffer, state);
    let Ok(Some((crop_bounds, captured_at))) = admitted else {
        give_back(raw);
        return admitted.map(|_| None);
    };
    let data = &mut buffer.datas_mut()[0];
    // The first frame is read so the helper can set up its ring and report
    // ready; a tiled frame needs this thread's GPU importer.
    let first = !hold.first_read();
    if first || hold.depth() == 0 || pipewire_frame_tiled(data, &state.format) {
        // A standby that cannot hold copies: only what changed, when the
        // slot it gets still holds an older frame of this stream.
        let outcome = match (first, seq) {
            (false, Some(seq)) if !pipewire_frame_tiled(data, &state.format) => {
                match damaged_pipewire_frame(data, state, crop_bounds, seq) {
                    Ok(Some(raw_frame)) => finish_pipewire_frame(raw_frame, state, captured_at),
                    Ok(None) => send_pipewire_frame(data, state, crop_bounds, captured_at),
                    Err(error) => Err(error),
                }
            }
            _ => send_pipewire_frame(data, state, crop_bounds, captured_at),
        };
        give_back(raw);
        return outcome;
    }
    for old in hold.push(HeldBuffer {
        raw,
        captured_at,
        crop_bounds,
        format: state.format,
    }) {
        give_back(old);
    }
    Ok(None)
}

/// An active KWin capture helper's frame: read into a slot of its ring,
/// copying only what changed when the slot holds an older frame.
fn damaged_active_pipewire_frame(
    stream: &pw::stream::Stream,
    state: &mut PipewireCaptureState,
) -> anyhow::Result<Option<StallSendOutcome>> {
    // SAFETY: the buffer goes back to the stream before this returns.
    let Some(raw) = std::ptr::NonNull::new(unsafe { stream.dequeue_raw_buffer() }) else {
        return Ok(None);
    };
    // SAFETY: `raw` came from this stream.
    let give_back = |raw: std::ptr::NonNull<pw::sys::pw_buffer>| unsafe {
        stream.queue_raw_buffer(raw.as_ptr());
    };
    let mut buffer = RawPipewireBuffer(raw);
    let seq = match &mut state.damage {
        Some(damage) => damage.record(&buffer),
        None => None,
    };
    let admitted = admit_pipewire_buffer(&mut buffer, state);
    let Ok(Some((crop_bounds, captured_at))) = admitted else {
        give_back(raw);
        return admitted.map(|_| None);
    };
    let data = &mut buffer.datas_mut()[0];
    let outcome = match seq {
        Some(seq) if !pipewire_frame_tiled(data, &state.format) => {
            match damaged_pipewire_frame(data, state, crop_bounds, seq) {
                Ok(Some(raw_frame)) => finish_pipewire_frame(raw_frame, state, captured_at),
                Ok(None) => send_pipewire_frame(data, state, crop_bounds, captured_at),
                Err(error) => Err(error),
            }
        }
        _ => send_pipewire_frame(data, state, crop_bounds, captured_at),
    };
    give_back(raw);
    outcome
}

/// A rectangle of a frame that changed, in buffer pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DamageRect {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

/// Frames of history the journal keeps: more than a standby's ring.
const DAMAGE_JOURNAL_LEN: usize = 32;
/// Rectangles per frame asked for; KWin sends up to 16.
const DAMAGE_REGIONS: i32 = 16;

/// KWin stamps every buffer with a sequence number (`SPA_META_Header`) and
/// the region that changed since the buffer before it
/// (`SPA_META_VideoDamage`), and renders each buffer whole. A slot that still
/// holds an older frame of the stream becomes the new frame by copying only
/// what changed since, as long as no buffer was missed in between.
struct DamageJournal {
    entries: std::collections::VecDeque<(u64, Vec<DamageRect>)>,
}

impl DamageJournal {
    /// Only KWin's damage is known to describe each buffer against the one
    /// before it, so only a KWin session keeps a journal, and only on a KWin
    /// release whose damage was proven exact in buffer pixels.
    fn for_session() -> Option<Self> {
        (std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|part| part.eq_ignore_ascii_case("KDE"))
        }) && kwin_damage_proven())
        .then(|| Self {
            entries: Default::default(),
        })
    }

    fn reset(&mut self) {
        self.entries.clear();
    }

    /// Notes a buffer's sequence number and damage; returns the sequence
    /// number, or `None` (and forgets everything) when either is missing.
    fn record(&mut self, buffer: &RawPipewireBuffer) -> Option<u64> {
        let (Some(seq), Some(rects)) = buffer_damage(buffer) else {
            self.entries.clear();
            return None;
        };
        if self
            .entries
            .back()
            .is_some_and(|(last, _)| seq != last.wrapping_add(1))
        {
            self.entries.clear();
        }
        self.entries.push_back((seq, rects));
        while self.entries.len() > DAMAGE_JOURNAL_LEN {
            self.entries.pop_front();
        }
        Some(seq)
    }

    /// What changed after the frame a slot holds (`held`: its sequence
    /// number + 1) up to the newest buffer; `None` unless that frame and
    /// every buffer since are in the journal.
    fn since(&self, held: u64) -> Option<Vec<DamageRect>> {
        let from = held.checked_sub(1)?;
        let (first, _) = self.entries.front()?;
        let (last, _) = self.entries.back()?;
        if from < *first || from >= *last {
            return None;
        }
        Some(
            self.entries
                .iter()
                .filter(|(seq, _)| *seq > from)
                .flat_map(|(_, rects)| rects.iter().copied())
                .collect(),
        )
    }
}

/// A buffer's sequence number (unless marked corrupted) and damage
/// rectangles (an empty list: nothing changed).
fn buffer_damage(buffer: &RawPipewireBuffer) -> (Option<u64>, Option<Vec<DamageRect>>) {
    let spa = buffer.spa();
    if spa.is_null() {
        return (None, None);
    }
    // SAFETY: the stream keeps the buffer and its metadata alive while this
    // thread holds it; the regions lie inside the meta's own size.
    unsafe {
        let header = spa::sys::spa_buffer_find_meta_data(
            spa,
            spa::sys::SPA_META_Header,
            std::mem::size_of::<spa::sys::spa_meta_header>(),
        )
        .cast::<spa::sys::spa_meta_header>();
        let seq = header
            .as_ref()
            .filter(|header| header.flags & spa::sys::SPA_META_HEADER_FLAG_CORRUPTED == 0)
            .map(|header| header.seq);
        let meta = spa::sys::spa_buffer_find_meta(spa, spa::sys::SPA_META_VideoDamage);
        let rects = meta
            .as_ref()
            .filter(|meta| !meta.data.is_null())
            .map(|meta| {
                let count = meta.size as usize / std::mem::size_of::<spa::sys::spa_meta_region>();
                std::slice::from_raw_parts(meta.data.cast::<spa::sys::spa_meta_region>(), count)
                    .iter()
                    .map(|region| region.region)
                    .take_while(|region| region.size.width > 0 && region.size.height > 0)
                    .map(|region| DamageRect {
                        x: i64::from(region.position.x),
                        y: i64::from(region.position.y),
                        width: i64::from(region.size.width),
                        height: i64::from(region.size.height),
                    })
                    .collect()
            });
        (seq, rects)
    }
}

/// The oldest KWin whose screencast damage was proven exact in buffer
/// pixels at fractional and integer scales. Older KWin scales damage from
/// logical pixels, which can leave changed pixels outside it, so it gets
/// whole-frame copies.
const KWIN_DAMAGE_PROVEN: (u32, u32) = (6, 8);

/// Whether this session's KWin is `KWIN_DAMAGE_PROVEN` or newer, asked once
/// over D-Bus. No answer within half a second counts as no.
fn kwin_damage_proven() -> bool {
    static PROVEN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PROVEN.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let asked = std::thread::Builder::new()
            .name("kwin-version".into())
            .spawn(move || {
                let info = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            let connection = ashpd::zbus::Connection::session().await.ok()?;
                            let reply = connection
                                .call_method(
                                    Some("org.kde.KWin"),
                                    "/KWin",
                                    Some("org.kde.KWin"),
                                    "supportInformation",
                                    &(),
                                )
                                .await
                                .ok()?;
                            reply.body().deserialize::<String>().ok()
                        })
                    });
                let _ = tx.send(info);
            });
        let info = asked
            .ok()
            .and_then(|_| rx.recv_timeout(Duration::from_millis(500)).ok())
            .flatten();
        let proven = info.as_deref().is_some_and(kwin_version_proven);
        tracing::info!(
            proven,
            version = ?info.as_deref().and_then(kwin_version_line),
            "KWin damage copies"
        );
        proven
    })
}

fn kwin_version_line(info: &str) -> Option<&str> {
    info.lines()
        .find_map(|line| line.trim().strip_prefix("KWin version:"))
        .map(str::trim)
}

fn kwin_version_proven(info: &str) -> bool {
    let Some(version) = kwin_version_line(info) else {
        return false;
    };
    let mut parts = version.split('.').map(|part| part.parse::<u32>());
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= KWIN_DAMAGE_PROVEN,
        _ => false,
    }
}

/// Top row, bottom row (exclusive), and the x ranges covered in between.
type DamageBand = (usize, usize, Vec<(usize, usize)>);

/// Damage rectangles of several buffers merged into horizontal bands, each
/// with its covered x ranges joined, so every changed pixel is copied once.
struct DamageBands {
    bands: Vec<DamageBand>,
    /// Pixels covered.
    area: usize,
}

impl DamageBands {
    fn new(rects: &[DamageRect], width: usize, height: usize) -> Self {
        let clip = |value: i64, limit: usize| value.clamp(0, limit as i64) as usize;
        // Each rectangle grows by one pixel on every side: older KWin scales
        // damage to a fractional output scale by rounding its origin and size
        // apart, which can leave the last changed column and row outside it.
        let clipped: Vec<(usize, usize, usize, usize)> = rects
            .iter()
            .map(|rect| {
                (
                    clip(rect.x - 1, width),
                    clip(rect.x + rect.width + 1, width),
                    clip(rect.y - 1, height),
                    clip(rect.y + rect.height + 1, height),
                )
            })
            .filter(|(left, right, top, bottom)| right > left && bottom > top)
            .collect();
        let mut edges: Vec<usize> = clipped
            .iter()
            .flat_map(|&(_, _, top, bottom)| [top, bottom])
            .collect();
        edges.sort_unstable();
        edges.dedup();
        let mut bands = Vec::new();
        let mut area = 0;
        for pair in edges.windows(2) {
            let (top, bottom) = (pair[0], pair[1]);
            let mut spans: Vec<(usize, usize)> = clipped
                .iter()
                .filter(|&&(_, _, rect_top, rect_bottom)| rect_top <= top && rect_bottom >= bottom)
                .map(|&(left, right, _, _)| (left, right))
                .collect();
            if spans.is_empty() {
                continue;
            }
            spans.sort_unstable();
            let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
            for (left, right) in spans {
                match merged.last_mut() {
                    Some(last) if left <= last.1 => last.1 = last.1.max(right),
                    _ => merged.push((left, right)),
                }
            }
            area += (bottom - top)
                * merged
                    .iter()
                    .map(|(left, right)| right - left)
                    .sum::<usize>();
            match bands.last_mut() {
                Some((_, last_bottom, last_spans))
                    if *last_bottom == top && *last_spans == merged =>
                {
                    *last_bottom = bottom;
                }
                _ => bands.push((top, bottom, merged)),
            }
        }
        Self { bands, area }
    }
}

/// The sequence number and damage metadata a KWin capture helper asks for.
fn damage_meta_params() -> anyhow::Result<Vec<Vec<u8>>> {
    let region = std::mem::size_of::<spa::sys::spa_meta_region>() as i32;
    let damage = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamMeta,
        spa::param::ParamType::Meta,
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_type,
            spa::pod::Value::Id(spa::utils::Id(spa::sys::SPA_META_VideoDamage)),
        ),
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_size,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Range {
                    default: region * DAMAGE_REGIONS,
                    min: region,
                    max: region * DAMAGE_REGIONS,
                },
            ))),
        )
    );
    let header = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamMeta,
        spa::param::ParamType::Meta,
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_type,
            spa::pod::Value::Id(spa::utils::Id(spa::sys::SPA_META_Header)),
        ),
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_META_size,
            spa::pod::Value::Int(std::mem::size_of::<spa::sys::spa_meta_header>() as i32),
        )
    );
    Ok(vec![
        serialize_pod(damage, "PipeWire damage metadata parameter")?,
        serialize_pod(header, "PipeWire header metadata parameter")?,
    ])
}

/// A KWin helper's copy of a shared-memory frame into a slot of its ring: only
/// the changed rows when the slot holds an older frame of the stream the
/// journal reaches back to, else the whole frame. `Ok(None)`: this frame
/// takes the ordinary path. `Ok(Some(None))`: no frame in the buffer.
fn damaged_pipewire_frame(
    data: &mut spa::buffer::Data,
    state: &mut PipewireCaptureState,
    crop_bounds: Option<CropBounds>,
    seq: u64,
) -> anyhow::Result<Option<Option<ffmpeg::frame::Video>>> {
    let (Some(damage), Some(slots)) = (state.damage.as_ref(), state.slots.as_deref()) else {
        return Ok(None);
    };
    if crop_bounds.is_some()
        || data.type_() == spa::buffer::DataType::DmaBuf
        || !data.flags().contains(spa::buffer::DataFlags::READABLE)
        || data
            .chunk()
            .flags()
            .contains(spa::buffer::ChunkFlags::CORRUPTED)
        || data.chunk().stride() < 0
    {
        return Ok(None);
    }
    let Some((pixel_format, bytes_per_pixel)) = pipewire_pixel_format(state.format.format()) else {
        return Ok(None);
    };
    let size = state.format.size();
    let (width, height) = (size.width as usize, size.height as usize);
    let row_bytes = width * bytes_per_pixel;
    let source_stride = match data.chunk().stride() as usize {
        0 => row_bytes,
        stride => stride,
    };
    let offset = data.chunk().offset() as usize;
    let chunk_size = data.chunk().size() as usize;
    if width == 0 || height == 0 || source_stride < row_bytes {
        return Ok(None);
    }
    let Some(source) = data.data() else {
        return Ok(None);
    };
    let limit = if chunk_size > 0 {
        offset.saturating_add(chunk_size).min(source.len())
    } else {
        source.len()
    };
    let frame_end = offset + (height - 1) * source_stride + row_bytes;
    if frame_end > limit {
        return Ok(None);
    }
    let Some(mut target) = slots.frame_in_ring(pixel_format, width as u32, height as u32) else {
        return Ok(None);
    };
    let target_stride = target.linesize;
    if target_stride < row_bytes {
        return Ok(None);
    }
    let changed = damage
        .since(target.held)
        .map(|rects| DamageBands::new(&rects, width, height));
    let target_bytes = target.frame.data_mut(0);
    match changed {
        Some(bands) if bands.area * 2 < width * height => {
            for (top, bottom, spans) in &bands.bands {
                for y in *top..*bottom {
                    for &(left, right) in spans {
                        let (start, len) =
                            (left * bytes_per_pixel, (right - left) * bytes_per_pixel);
                        let from = offset + y * source_stride + start;
                        let to = y * target_stride + start;
                        target_bytes[to..to + len].copy_from_slice(&source[from..from + len]);
                    }
                }
            }
        }
        _ => {
            for y in 0..height {
                let from = offset + y * source_stride;
                let to = y * target_stride;
                target_bytes[to..to + row_bytes].copy_from_slice(&source[from..from + row_bytes]);
            }
        }
    }
    target.set_held(seq.wrapping_add(1));
    Ok(Some(Some(target.frame)))
}

#[cfg(test)]
mod silent_relink_tests {
    use super::{RELINK_AFTER, RELINK_MAX, SilentRelink};

    const MS: u64 = 1_000_000;

    #[test]
    fn relinks_after_a_silent_second_then_less_often() {
        let mut relink = SilentRelink::new();
        assert!(
            !relink.due(0, 5_000 * MS),
            "never relinks before a first frame"
        );
        assert!(!relink.due(1_000 * MS, 1_900 * MS));
        assert!(relink.due(1_000 * MS, 2_000 * MS));
        // The first frame of the new link does not reset the wait.
        assert!(!relink.due(2_100 * MS, 3_900 * MS));
        assert!(relink.due(2_100 * MS, 4_100 * MS));
        assert!(!relink.due(2_100 * MS, 7_000 * MS));
        assert!(relink.due(2_100 * MS, 8_100 * MS));
        assert_eq!(relink.wait, RELINK_MAX);
        assert!(relink.due(2_100 * MS, 16_100 * MS));
        assert_eq!(relink.wait, RELINK_MAX);
    }

    #[test]
    fn frames_that_flow_again_reset_the_wait() {
        let mut relink = SilentRelink::new();
        assert!(relink.due(1_000 * MS, 2_000 * MS));
        assert!(relink.due(1_000 * MS, 4_000 * MS));
        // A frame well after the relink: frames flow again.
        assert!(!relink.due(5_000 * MS, 5_000 * MS));
        assert_eq!(relink.wait, RELINK_AFTER);
        assert!(relink.due(5_000 * MS, 6_000 * MS));
    }
}

#[cfg(test)]
mod held_frames_tests {
    use super::HeldPipewireFrames;

    fn frames_with(buffers: usize, ring_depth: usize) -> HeldPipewireFrames {
        let frames = HeldPipewireFrames::new(Box::new(|_| {}), ring_depth);
        for _ in 0..buffers {
            frames.added_buffer();
        }
        frames
    }

    #[test]
    fn a_standby_never_keeps_most_of_a_small_pool() {
        // GNOME offers 8 buffers; the smallest ring is 6.
        assert_eq!(frames_with(8, 6).depth(), 0);
        assert_eq!(frames_with(13, 6).depth(), 0);
        assert_eq!(frames_with(14, 6).depth(), 6);
        // KWin offers 3.
        assert_eq!(frames_with(3, 6).depth(), 0);
    }
}

#[cfg(test)]
mod damage_journal_tests {
    use super::{DamageJournal, DamageRect};

    #[test]
    fn damage_copies_only_on_a_proven_kwin() {
        let info = |version: &str| {
            format!("==========\nVersion\n=======\nKWin version: {version}\nQt Version: 6.9.1\n")
        };
        assert!(super::kwin_version_proven(&info("6.8.4")));
        assert!(super::kwin_version_proven(&info("6.10.0")));
        assert!(super::kwin_version_proven(&info("7.0.1")));
        assert!(!super::kwin_version_proven(&info("6.4.5")));
        assert!(!super::kwin_version_proven(&info("6.7.90")));
        assert!(!super::kwin_version_proven(&info("garbage")));
        assert!(!super::kwin_version_proven("no version here"));
    }

    fn rect(x: i64) -> DamageRect {
        DamageRect {
            x,
            y: 0,
            width: 1,
            height: 1,
        }
    }

    #[test]
    fn reaches_back_only_over_unbroken_buffers() {
        let mut journal = DamageJournal {
            entries: Default::default(),
        };
        for seq in 10..15 {
            journal.entries.push_back((seq, vec![rect(seq as i64)]));
        }
        // A slot holding buffer 12 (tag 13) needs what buffers 13 and 14 changed.
        assert_eq!(journal.since(13), Some(vec![rect(13), rect(14)]));
        assert_eq!(journal.since(11), Some((11..15).map(rect).collect()));
        // Unknown, older than the journal, or the newest buffer itself.
        assert_eq!(journal.since(0), None);
        assert_eq!(journal.since(10), None);
        assert_eq!(journal.since(15), None);
        journal.reset();
        assert_eq!(journal.since(13), None);
    }

    #[test]
    fn bands_cover_each_changed_pixel_once() {
        let rect = |x, y, width, height| DamageRect {
            x,
            y,
            width,
            height,
        };
        // The same window damaged in three buffers, a tile inside it, and a
        // rectangle reaching past the frame.
        let rects = [
            rect(100, 100, 400, 200),
            rect(100, 100, 400, 200),
            rect(150, 150, 50, 50),
            rect(100, 100, 400, 200),
            rect(900, 250, 200, 100),
        ];
        let bands = super::DamageBands::new(&rects, 1000, 1000);
        // Every rectangle grows by a pixel on each side, clipped to the frame.
        assert_eq!(bands.area, 402 * 202 + 101 * 102);
        assert_eq!(
            bands.bands,
            vec![
                (99, 249, vec![(99, 501)]),
                (249, 301, vec![(99, 501), (899, 1000)]),
                (301, 351, vec![(899, 1000)]),
            ]
        );
        assert_eq!(super::DamageBands::new(&[], 1000, 1000).area, 0);
        // A change KWin 6.4 reports at 1.5x as x 1, width 3 really ends in
        // column 4: the grown band covers it.
        let scaled = super::DamageBands::new(&[rect(1, 1, 3, 3)], 10, 10);
        assert_eq!(scaled.bands, vec![(0, 5, vec![(0, 5)])]);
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
    slots: Option<&crate::standby_linux::SlotFrames>,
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
    let dmabuf_fd = (data.type_() == spa::buffer::DataType::DmaBuf).then(|| data.fd());
    let fd = matches!(
        data.type_(),
        spa::buffer::DataType::DmaBuf | spa::buffer::DataType::MemFd
    )
    .then(|| data.fd());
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

    let (width, height) = (crop_width as u32, crop_height as u32);
    let mut frame = slots
        .and_then(|slots| slots.frame(pixel_format, width, height))
        .unwrap_or_else(|| ffmpeg::frame::Video::new(pixel_format, width, height));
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
    use super::AlsaHardwareCard;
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
        fn snd_config_get_integer(config: *const c_void, result: *mut std::ffi::c_long) -> c_int;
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
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) enum CaptureBackend {
        /// The PulseAudio ALSA plugin (PulseAudio or PipeWire's pulse server).
        Pulse,
        /// A sound card opened directly, which a running sound server cannot share.
        Hardware,
        ExclusiveHardware(AlsaHardwareCard),
        /// Any other plugin: PipeWire's own ALSA plugin, JACK, a file, a null device.
        Other,
    }

    fn nested_pcm(
        root: *mut c_void,
        node: *mut c_void,
        key: &CStr,
        side: &CStr,
        depth: usize,
        allow_shared: bool,
    ) -> anyhow::Result<CaptureBackend> {
        let node = child(node, key).context("ALSA input slave is missing")?;
        let named = string(node)
            .map(|name| definition(root, c"pcm_slave", &name))
            .transpose()?;
        let slave = named.as_ref().map_or(node, |config| config.raw);
        let pcm = child(slave, c"pcm").context("ALSA input slave PCM is missing")?;
        node_capture_backend(root, pcm, side, depth + 1, allow_shared)
    }

    /// `side` is the `asym` branch to follow: `capture` or `playback`.
    fn node_capture_backend(
        root: *mut c_void,
        node: *mut c_void,
        side: &CStr,
        depth: usize,
        allow_shared: bool,
    ) -> anyhow::Result<CaptureBackend> {
        ensure!(
            depth < 32,
            "ALSA input configuration exceeds the alias depth limit"
        );
        if let Some(name) = string(node) {
            let resolved = definition(root, c"pcm", &name)?;
            return node_capture_backend(root, resolved.raw, side, depth + 1, allow_shared);
        }
        let kind = child(node, c"type")
            .and_then(string)
            .context("ALSA input plugin type is missing")?;
        match kind.as_bytes() {
            b"pulse" => Ok(CaptureBackend::Pulse),
            b"hw" if allow_shared => Ok(CaptureBackend::Hardware),
            b"hw" => Ok(resolved_hardware_card(node)
                .map_or(CaptureBackend::Other, CaptureBackend::ExclusiveHardware)),
            b"asym" => nested_pcm(root, node, side, side, depth, allow_shared),
            b"file" if child(node, c"infile").is_some() => Ok(CaptureBackend::Other),
            b"plug" | b"rate" | b"route" | b"linear" | b"lfloat" | b"copy" | b"softvol"
            | b"mmap_emul" => nested_pcm(root, node, c"slave", side, depth, allow_shared),
            b"dsnoop" | b"dmix" | b"file" if allow_shared => {
                nested_pcm(root, node, c"slave", side, depth, allow_shared)
            }
            _ if allow_shared && child(node, c"slave").is_some() => {
                nested_pcm(root, node, c"slave", side, depth, allow_shared)
            }
            b"multi" => {
                bail!("ALSA input has multiple backends; cannot identify a single Pulse route")
            }
            _ => Ok(CaptureBackend::Other),
        }
    }

    fn resolved_hardware_card(node: *mut c_void) -> Option<AlsaHardwareCard> {
        let card = child(node, c"card")?;
        if let Some(name) = string(card) {
            let name = name.to_str().ok()?;
            if name.is_empty() {
                return None;
            }
            if name
                .strip_prefix('-')
                .unwrap_or(name)
                .bytes()
                .all(|byte| byte.is_ascii_digit())
            {
                return name
                    .parse()
                    .ok()
                    .filter(|index| *index >= 0)
                    .map(AlsaHardwareCard::Index);
            }
            return name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
                .then(|| AlsaHardwareCard::Id(name.to_owned()));
        }
        let mut index = 0;
        if unsafe { snd_config_get_integer(card, &mut index) } < 0 {
            return None;
        }
        i32::try_from(index)
            .ok()
            .filter(|index| *index >= 0)
            .map(AlsaHardwareCard::Index)
    }

    pub(super) fn capture_backend(device_name: &str) -> anyhow::Result<CaptureBackend> {
        backend(device_name, c"capture", true)
    }

    pub(super) fn playback_backend(device_name: &str) -> anyhow::Result<CaptureBackend> {
        backend(device_name, c"playback", true)
    }

    pub(super) fn exclusive_hardware_card(device_name: &str) -> Option<AlsaHardwareCard> {
        match backend(device_name, c"capture", false).ok()? {
            CaptureBackend::ExclusiveHardware(card) => Some(card),
            _ => None,
        }
    }

    fn backend(
        device_name: &str,
        side: &CStr,
        allow_shared: bool,
    ) -> anyhow::Result<CaptureBackend> {
        let name = CString::new(device_name).context("Invalid ALSA input name")?;
        let mut raw = std::ptr::null_mut();
        let status = unsafe { snd_config_update_ref(&mut raw) };
        if status < 0 || raw.is_null() {
            return Err(anyhow!("Could not read ALSA input configuration: {status}"));
        }
        let root = Config { raw, shared: true };
        let input = definition(root.raw, c"pcm", &name)?;
        node_capture_backend(root.raw, input.raw, side, 0, allow_shared)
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
            configured_capture_backend_with_sharing(text, true)
        }

        fn configured_capture_backend_with_sharing(
            text: &str,
            allow_shared: bool,
        ) -> anyhow::Result<CaptureBackend> {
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
            node_capture_backend(root.raw, input.raw, c"capture", 0, allow_shared)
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
            node_capture_backend(root.raw, output.raw, c"playback", 0, true)
        }

        #[test]
        fn default_exclusive_capture_follows_only_nonsharing_hardware() {
            for (config, expected) in [
                ("pcm.default { type hw card 0 }", true),
                ("pcm.default { type hw card -1 }", false),
                (r#"pcm.default { type hw card "-1" }"#, false),
                (r#"pcm.default { type hw card "not a card ID" }"#, false),
                (
                    "pcm.default { type asym playback.pcm { type hw card 0 } capture.pcm { type pulse } }",
                    false,
                ),
                (
                    "pcm.default { type file file /dev/null slave.pcm { type hw card 0 } }",
                    false,
                ),
                (
                    "pcm.default { type rate slave.pcm { type hw card 0 } }",
                    true,
                ),
                (r#"pcm.default { type hw card "" }"#, false),
                ("pcm.default { type hw }", false),
                (r#"pcm.default { type hw card "$CARD" }"#, false),
                (
                    "pcm.hard { type hw card 0 } pcm.default { type asym playback.pcm { type pulse } capture.pcm { type plug slave.pcm hard } }",
                    true,
                ),
                (
                    r#"pcm.hard { @args [ CARD ] @args.CARD { type integer } type hw card $CARD } pcm.default { type plug slave.pcm "hard:0" }"#,
                    true,
                ),
                ("pcm.default { type plug slave.pcm { type pulse } }", false),
                ("pcm.default { type pipewire }", false),
                ("pcm.default { type jack }", false),
                (
                    "pcm.default { type plug slave.pcm { type dsnoop ipc_key 1 slave.pcm { type hw card 0 } } }",
                    false,
                ),
                (
                    "pcm.default { type dmix slave.pcm { type hw card 0 } }",
                    false,
                ),
                ("pcm.default { type multi }", false),
                ("pcm.default { type plug slave.pcm nonexistent }", false),
                (
                    "pcm.hard { @args [ CARD ] @args.CARD { type integer } type hw card $CARD } pcm.default { type plug slave.pcm hard }",
                    false,
                ),
                (
                    "pcm.default { type unrecognized slave.pcm { type hw card 0 } }",
                    false,
                ),
            ] {
                assert_eq!(
                    matches!(
                        configured_capture_backend_with_sharing(config, false),
                        Ok(CaptureBackend::ExclusiveHardware(_))
                    ),
                    expected,
                    "{config}",
                );
            }
            assert_eq!(
                configured_capture_backend_with_sharing(
                    r#"pcm.default { type hw card "MicA" }"#,
                    false,
                )
                .unwrap(),
                CaptureBackend::ExclusiveHardware(AlsaHardwareCard::Id("MicA".to_owned())),
            );
            assert_eq!(
                configured_capture_backend_with_sharing("pcm.default { type hw card 10 }", false)
                    .unwrap(),
                CaptureBackend::ExclusiveHardware(AlsaHardwareCard::Index(10)),
            );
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AlsaHardwareCard {
    Index(i32),
    Id(String),
}

pub(crate) fn default_microphone_alsa_card() -> Option<AlsaHardwareCard> {
    alsa_input_backend::exclusive_hardware_card("default")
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
        // Mixed audio stops here without a separate finish_capture pass.
        // Restoring the input first makes the last monitor check discard the tail.
        self.inner.stop().await?;
        drop(self.monitor_route.take());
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

/// Makes `pactl subscribe` die with Cap. The kernel sends the child SIGKILL
/// when the thread that spawned it exits, so a killed or crashed Cap never
/// leaves it holding a sound server connection. Call it only from a thread
/// that lives as long as the child's owner.
fn die_with_parent(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent = unsafe { libc::getpid() };
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Cap went before the line above took effect.
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
}

fn spawn_route_subscribe() -> (std::sync::mpsc::Receiver<()>, Option<std::process::Child>) {
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let mut command = Command::new("pactl");
    command
        .arg("subscribe")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    die_with_parent(&mut command);
    let mut child = pactl_subscribe::spawn(&mut command).ok();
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
            if cancel.is_cancelled() {
                break;
            }
            if *route.lock().unwrap() != Some(current) {
                event_pending = true;
                continue;
            }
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
    video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
) -> anyhow::Result<()> {
    capture_x11_ticking(
        video_info,
        input_config,
        video_tx,
        stop_token,
        health_tx,
        None,
    )
}

/// [`capture_x11`]; for a capture helper, the loop stamps the liveness at
/// least every 10 ms so the helper can show its capture is still running, and
/// keeps up to the given number of shared-memory frames out without copying.
fn capture_x11_ticking(
    video_info: VideoInfo,
    input_config: X11InputConfig,
    mut video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
    helper: Option<X11HelperCapture>,
) -> anyhow::Result<()> {
    let (liveness, publish_slots, ring, pace) = match helper {
        Some(helper) => (
            Some(helper.liveness),
            Some(helper.publish_slots),
            Some(helper.ring),
            Some(helper.pace),
        ),
        None => (None, None, None, None),
    };
    let tick = || {
        if let Some(liveness) = &liveness {
            liveness.store(crate::standby_linux::mono_now_ns(), Ordering::Release);
        }
    };
    tick();
    let mut grabber = X11Grabber::new(&input_config)?;
    if let Some(slots) = publish_slots {
        grabber.set_publish_slots(slots);
    }
    if let Some(ring) = ring {
        grabber.set_ring(ring);
    }
    grabber.output = video_info;
    let output = if input_config.window_id.is_none() {
        xfwm::Output::recording(
            grabber.root,
            grabber.x,
            grabber.y,
            grabber.width,
            grabber.height,
        )?
    } else {
        None
    };
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(input_config.fps.max(1)));
    let started = Instant::now();
    let mut next_capture = Instant::now();
    let mut sent = 0u64;
    let mut dropped = 0u64;

    while !stop_token.is_cancelled() {
        // A paced standby skips this frame's readback: the X server and the
        // encoder share the machine.
        if !pace.as_ref().is_some_and(|pace| pace.skip()) {
            let mut frame = match (grabber.grab_from(output.as_deref()), output.as_deref()) {
                (Ok(frame), _) => frame,
                (Err(error), Some(output)) => {
                    output.mark_lost();
                    // Give the app's loss handler time to finalize the valid frames.
                    // Never switch to the root drawable while controls may be visible.
                    let lost = Instant::now();
                    while sent > 0 && lost.elapsed() < Duration::from_secs(3) {
                        if stop_token.is_cancelled() {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    return Err(error);
                }
                (Err(error), None) if input_config.window_id.is_some() => return Err(error),
                (Err(error), None) => {
                    // X11 servers can transiently fail GetImage (e.g. while the
                    // root geometry changes). Log, back off one interval, retry.
                    // A capture helper that retries is still running, as the
                    // app's own capture keeps running here.
                    tracing::warn!(error = %error, "X11 frame capture failed");
                    std::thread::sleep(frame_interval);
                    tick();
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
        }

        // Pace to the requested framerate without accumulating drift, while
        // staying responsive to stop requests (wake at most once per interval).
        next_capture += frame_interval;
        let now = Instant::now();
        if next_capture > now {
            let wait = (next_capture - now).min(frame_interval);
            if liveness.is_some() {
                let until = now + wait;
                loop {
                    tick();
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    std::thread::sleep(left.min(Duration::from_millis(10)));
                }
            } else {
                std::thread::sleep(wait);
            }
        } else {
            next_capture = now;
        }
        tick();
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
    /// A capture helper's shared ring: the X server writes frames straight
    /// into its slots.
    ring: Option<Arc<crate::standby_linux::SlotFrames>>,
    /// The ring generation attached to the X server, and its segment.
    ring_seg: Option<(u32, x11rb::protocol::shm::Seg)>,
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
    publish_slots: usize,
    scratch: Option<ShmSegment>,
    logged_copy_fallback: bool,
}

impl ShmPool {
    fn new(conn: Arc<RustConnection>, segment: ShmSegment) -> Self {
        Self {
            conn,
            slots: vec![segment],
            publish_slots: X11_SHM_PUBLISH_SLOTS,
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
        area: Rectangle,
        image_bytes: usize,
        format: ffmpeg::format::Pixel,
        force_copy: bool,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        let required = Self::segment_size(image_bytes)?;
        self.slots.retain(|slot| slot.len() == required);

        if let Some(index) = self.slots.iter_mut().position(|slot| slot.is_exclusive()) {
            return self.publish_or_copy_slot(index, drawable, area, format, force_copy);
        }

        if !force_copy && self.slots.len() < self.publish_slots {
            self.slots.push(
                ShmSegment::new(&self.conn, required)
                    .context("allocate X11 shared-memory frame")?,
            );
            let index = self.slots.len() - 1;
            return self.publish_or_copy_slot(index, drawable, area, format, force_copy);
        }

        self.copy_from_scratch(drawable, area, required, format, force_copy)
    }

    fn publish_or_copy_slot(
        &mut self,
        index: usize,
        drawable: u32,
        area: Rectangle,
        format: ffmpeg::format::Pixel,
        force_copy: bool,
    ) -> anyhow::Result<ffmpeg::frame::Video> {
        let Rectangle {
            x,
            y,
            width,
            height,
        } = area;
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
        area: Rectangle,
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
        let Rectangle {
            x,
            y,
            width,
            height,
        } = area;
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

pub fn check_x11_window_capture() -> anyhow::Result<()> {
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string());
    let (conn, _) = x11rb::connect(Some(&display))
        .with_context(|| format!("connect to X11 display {display}"))?;
    require_xcomposite(&conn)
}

fn require_xcomposite(conn: &RustConnection) -> anyhow::Result<()> {
    let version = conn
        .composite_query_version(0, 4)
        .context("XComposite is required for isolated window capture")?
        .reply()
        .context("query XComposite version")?;
    if version.major_version == 0 && version.minor_version < 2 {
        bail!("XComposite 0.2 or later is required for isolated window capture");
    }
    Ok(())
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
            require_xcomposite(&conn)?;
            conn.change_window_attributes(
                id,
                &ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::EXPOSURE),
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
            ring: None,
            ring_seg: None,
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

    /// How many shared-memory frames may be out at once before frames are
    /// copied instead.
    pub fn set_publish_slots(&mut self, slots: usize) {
        if let GrabBackend::Shm(pool) = &mut self.backend {
            pool.publish_slots = slots.max(X11_SHM_PUBLISH_SLOTS);
        }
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
        let mut needs_first_paint = false;
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::Expose(event) if event.window == window.id && window.pixmap == 0 => {
                    needs_first_paint = true;
                }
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
        if needs_first_paint {
            // Without a compositor, redirecting an obscured window exposes a new
            // pixmap. Let the client repaint before reading its empty background.
            std::thread::sleep(Duration::from_millis(80));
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
        if self.window.is_some() {
            return self.grab_from(None);
        }
        let output = xfwm::Output::screenshot(
            self.root,
            Rectangle {
                x: self.x,
                y: self.y,
                width: self.width,
                height: self.height,
            },
        )?;
        self.grab_from(output.as_deref())
    }

    fn grab_from(&mut self, output: Option<&xfwm::Output>) -> anyhow::Result<ffmpeg::frame::Video> {
        self.refresh_window_pixmap()?;
        let (drawable, x, y) = match &self.window {
            Some(window) => {
                let border = i16::try_from(window.border_width)
                    .context("X11 window border exceeds capture limits")?;
                (window.pixmap, border, border)
            }
            None => (
                output.map_or(self.root, xfwm::Output::drawable),
                self.x,
                self.y,
            ),
        };
        let source = if let Some(frame) = self.read_into_ring(drawable, x, y) {
            frame
        } else if self.uses_shm() {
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

        if let Some(output) = output {
            output.confirm_frame()?;
        }
        let mut frame = prepare_pipewire_frame(source, &mut self.scaler, self.output)?;

        if self.show_cursor
            && let Err(error) = self.composite_cursor(&mut frame)
        {
            tracing::trace!(error = %error, "X11 cursor composite skipped");
        }

        Ok(frame)
    }

    /// A capture helper's frame, written by the X server straight into a
    /// free slot of the helper's ring. `None` when the frame cannot go there
    /// as it is (it would be scaled, or rows differ), so the usual read runs.
    fn read_into_ring(&mut self, drawable: u32, x: i16, y: i16) -> Option<ffmpeg::frame::Video> {
        let slots = self.ring.clone()?;
        let (width, height) = (u32::from(self.width), u32::from(self.height));
        if !self.uses_shm()
            || self.output.pixel_format != self.source_pixel
            || self.output.width != width
            || self.output.height != height
        {
            return None;
        }
        let stride = linux_shm::image_stride(self.width, self.bits_per_pixel, self.scanline_pad)?;
        let target = slots.frame_in_ring(self.source_pixel, width, height)?;
        if target.linesize != stride {
            return None;
        }
        match self.read_ring_image(&target, drawable, x, y, stride) {
            Ok(()) => Some(target.frame),
            Err(error) => {
                tracing::warn!(
                    error = %format!("{error:#}"),
                    "X11 capture into the shared ring failed; copying frames instead"
                );
                self.ring = None;
                None
            }
        }
    }

    fn read_ring_image(
        &mut self,
        target: &crate::standby_linux::RingTarget,
        drawable: u32,
        x: i16,
        y: i16,
        stride: usize,
    ) -> anyhow::Result<()> {
        use x11rb::protocol::shm::ConnectionExt as _;
        let seg = match self.ring_seg {
            Some((generation, seg)) if generation == target.generation => seg,
            _ => {
                if let Some((_, old)) = self.ring_seg.take()
                    && let Ok(cookie) = self.conn.shm_detach(old)
                {
                    cookie.ignore_error();
                }
                let seg = self
                    .conn
                    .generate_id()
                    .context("allocate MIT-SHM segment id")?;
                self.conn
                    .shm_attach_fd(seg, target.fd().context("share the ring")?, false)
                    .context("request MIT-SHM fd attach")?
                    .check()
                    .context("X server could not attach the ring")?;
                self.ring_seg = Some((target.generation, seg));
                seg
            }
        };
        let reply = self
            .conn
            .shm_get_image(
                drawable,
                x,
                y,
                self.width,
                self.height,
                u32::MAX,
                ImageFormat::Z_PIXMAP.into(),
                seg,
                target.offset,
            )
            .context("request X11 image into the ring")?
            .reply()
            .context("read X11 image into the ring")?;
        let written = usize::try_from(reply.size).unwrap_or(usize::MAX);
        let expected = stride * usize::from(self.height);
        anyhow::ensure!(
            written == expected,
            "X11 image into the ring was {written} bytes, expected {expected}"
        );
        Ok(())
    }

    /// A capture helper's ring for frames the X server writes in place.
    pub(crate) fn set_ring(&mut self, ring: Arc<crate::standby_linux::SlotFrames>) {
        self.ring = Some(ring);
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
            Rectangle {
                x,
                y,
                width,
                height,
            },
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
        FrameScaler, LinuxCaptureSource, PipewireNodeInput, VideoInfo, capture_pipewire_node,
        frame_from_pipewire_data, pipewire_dmabuf_format_param, pipewire_format_param,
        prefers_wayland_environment, prepare_pipewire_frame, spa, wayland_area_matches_display,
        wayland_video_info,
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
                        memfd_only: false,
                        fd: socket.into(),
                        node_id,
                        fps: 30,
                        crop_bounds: None,
                        video_crop_meta: false,
                        keep_shape: false,
                        cursor: None,
                        liveness: None,
                        slots: None,
                        hold: None,
                        pace: None,
                    },
                    video_tx,
                    stop,
                    health_tx,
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
        let frame = frame_from_pipewire_data(data, format, None, None)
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
        let frame = frame_from_pipewire_data(data, format, None, None)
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
        let frame = frame_from_pipewire_data(data, format, None, None)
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

#[cfg(test)]
mod cursor_metadata_tests {
    use super::{
        CropBounds, CursorOnly, VideoInfo, cursor_meta_param, cursor_metadata_desktop,
        cursor_only_buffer, cursor_sample, fitted_cursor_position, spa, wayland_cursor_mode,
    };
    use ashpd::desktop::screencast::CursorMode;
    use scap_targets::bounds::{PhysicalPosition, PhysicalSize};
    use spa::buffer::meta::MetaCursor;
    use spa::param::video::VideoFormat;
    use spa::sys::{spa_meta_bitmap, spa_meta_cursor};
    use std::time::Instant;

    struct Bitmap<'a> {
        format: VideoFormat,
        width: u32,
        height: u32,
        pixels: &'a [u8],
    }

    /// Cursor metadata as a producer lays it out: the cursor, then its bitmap
    /// header, then the pixels. `u64` words keep it aligned.
    fn meta(
        id: u32,
        position: (i32, i32),
        hotspot: (i32, i32),
        bitmap: Option<Bitmap>,
    ) -> Vec<u64> {
        let cursor_len = std::mem::size_of::<spa_meta_cursor>();
        let bitmap_len = std::mem::size_of::<spa_meta_bitmap>();
        let pixels_len = bitmap.as_ref().map_or(0, |bitmap| bitmap.pixels.len());
        let mut words = vec![0_u64; (cursor_len + bitmap_len + pixels_len).div_ceil(8)];
        let base = words.as_mut_ptr().cast::<u8>();
        let mut cursor: spa_meta_cursor = unsafe { std::mem::zeroed() };
        cursor.id = id;
        cursor.position.x = position.0;
        cursor.position.y = position.1;
        cursor.hotspot.x = hotspot.0;
        cursor.hotspot.y = hotspot.1;
        if let Some(bitmap) = bitmap {
            cursor.bitmap_offset = cursor_len as u32;
            let mut header: spa_meta_bitmap = unsafe { std::mem::zeroed() };
            header.format = bitmap.format.as_raw();
            header.size.width = bitmap.width;
            header.size.height = bitmap.height;
            header.stride = (bitmap.width * 4) as i32;
            header.offset = bitmap_len as u32;
            unsafe {
                base.add(cursor_len)
                    .cast::<spa_meta_bitmap>()
                    .write_unaligned(header);
                std::ptr::copy_nonoverlapping(
                    bitmap.pixels.as_ptr(),
                    base.add(cursor_len + bitmap_len),
                    bitmap.pixels.len(),
                );
            }
        }
        unsafe { base.cast::<spa_meta_cursor>().write_unaligned(cursor) };
        words
    }

    fn as_meta(words: &[u64]) -> &MetaCursor {
        unsafe { &*words.as_ptr().cast::<MetaCursor>() }
    }

    fn size(width: u32, height: u32) -> spa::utils::Rectangle {
        spa::utils::Rectangle { width, height }
    }

    #[test]
    fn a_display_cursor_is_placed_in_the_frame_with_its_image() {
        // Two BGRA pixels: blue opaque, red half transparent.
        let pixels = [255, 0, 0, 255, 0, 0, 255, 128];
        let words = meta(
            1,
            (960, 540),
            (1, 0),
            Some(Bitmap {
                format: VideoFormat::BGRA,
                width: 2,
                height: 1,
                pixels: &pixels,
            }),
        );
        let sample = cursor_sample(as_meta(&words), size(1920, 1080), None, Instant::now());
        assert_eq!(sample.position, Some((0.5, 0.5)));
        let image = sample.image.unwrap();
        assert_eq!(
            (image.width, image.height, image.hotspot),
            (2, 1, (1.0, 0.0))
        );
        assert_eq!(image.rgba, vec![0, 0, 255, 255, 255, 0, 0, 128]);
    }

    #[test]
    fn positions_follow_the_stream_size_at_fractional_scale() {
        // A 1920 x 1080 display at 150 % streams 2880 x 1620 pixels.
        let words = meta(1, (720, 1215), (0, 0), None);
        let sample = cursor_sample(as_meta(&words), size(2880, 1620), None, Instant::now());
        assert_eq!(sample.position, Some((0.25, 0.75)));
        assert_eq!(sample.image, None);
    }

    #[test]
    fn area_recordings_place_the_cursor_in_the_area() {
        let crop = CropBounds::new(
            PhysicalPosition::new(100.0, 200.0),
            PhysicalSize::new(800.0, 400.0),
        );
        let inside = meta(1, (500, 400), (0, 0), None);
        let sample = cursor_sample(
            as_meta(&inside),
            size(1920, 1080),
            Some(crop),
            Instant::now(),
        );
        assert_eq!(sample.position, Some((0.5, 0.5)));
        let outside = meta(1, (50, 200), (0, 0), None);
        let sample = cursor_sample(
            as_meta(&outside),
            size(1920, 1080),
            Some(crop),
            Instant::now(),
        );
        assert_eq!(sample.position, Some((-0.0625, 0.0)));
    }

    #[test]
    fn a_pointer_off_the_stream_has_no_position() {
        let words = meta(0, (10, 10), (0, 0), None);
        let sample = cursor_sample(as_meta(&words), size(1920, 1080), None, Instant::now());
        assert_eq!(sample.position, None);
        assert_eq!(sample.image, None);
    }

    #[test]
    fn an_empty_bitmap_is_the_hidden_cursor_and_padding_reads_opaque() {
        let hidden = meta(
            1,
            (5, 5),
            (0, 0),
            Some(Bitmap {
                format: VideoFormat::RGBA,
                width: 0,
                height: 0,
                pixels: &[],
            }),
        );
        let image = cursor_sample(as_meta(&hidden), size(100, 100), None, Instant::now())
            .image
            .unwrap();
        assert_eq!((image.width, image.height), (0, 0));
        let padded = meta(
            1,
            (5, 5),
            (0, 0),
            Some(Bitmap {
                format: VideoFormat::xRGB,
                width: 1,
                height: 1,
                pixels: &[0, 10, 20, 30],
            }),
        );
        let image = cursor_sample(as_meta(&padded), size(100, 100), None, Instant::now())
            .image
            .unwrap();
        assert_eq!(image.rgba, vec![10, 20, 30, 255]);
    }

    #[test]
    fn a_resized_window_places_the_cursor_where_its_fitted_frame_is() {
        let video = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, 900, 700, 60);
        // The window kept its size: nothing moves.
        assert_eq!(
            fitted_cursor_position((0.25, 0.75), (900, 700), video),
            (0.25, 0.75)
        );
        // Grown to 1300 x 800: fitted to 900 x 554 with 73 px bars above and below.
        let (x, y) = fitted_cursor_position((0.0, 0.0), (1300, 800), video);
        assert_eq!(x, 0.0);
        assert!((y - 73.0 / 700.0).abs() < 1e-9);
        let (x, y) = fitted_cursor_position((1.0, 1.0), (1300, 800), video);
        assert_eq!(x, 1.0);
        assert!((y - (73.0 + 554.0) / 700.0).abs() < 1e-9);
        let (x, y) = fitted_cursor_position((0.5, 0.5), (1300, 800), video);
        assert!((x - 0.5).abs() < 1e-9 && (y - 0.5).abs() < 1e-9);
    }

    #[test]
    fn only_measured_desktops_get_the_cursor_as_metadata() {
        for desktop in ["ubuntu:GNOME", "GNOME-Classic:GNOME", "KDE", "GNOME"] {
            assert!(cursor_metadata_desktop(Some(desktop)), "{desktop}");
        }
        for desktop in [
            None,
            Some(""),
            Some("GNOME-Flashback"),
            Some("Unity"),
            Some("niri"),
            Some("COSMIC"),
            Some("Hyprland"),
        ] {
            assert!(!cursor_metadata_desktop(desktop), "{desktop:?}");
        }
    }

    #[test]
    fn cursor_only_buffers_are_not_frames() {
        let empty = spa::buffer::ChunkFlags::empty();
        let corrupted = spa::buffer::ChunkFlags::CORRUPTED;
        assert_eq!(cursor_only_buffer(0, empty, false), Some(CursorOnly::Empty));
        assert_eq!(
            cursor_only_buffer(0, corrupted, false),
            Some(CursorOnly::Corrupted)
        );
        assert_eq!(
            cursor_only_buffer(4096, corrupted, false),
            Some(CursorOnly::Corrupted)
        );
        assert_eq!(
            cursor_only_buffer(0, corrupted, true),
            Some(CursorOnly::Corrupted)
        );
        assert_eq!(cursor_only_buffer(4096, empty, false), None);
        // A DMA-BUF frame with its chunk size left unset is still a frame.
        assert_eq!(cursor_only_buffer(0, empty, true), None);
    }

    #[test]
    fn the_cursor_is_sent_as_metadata_only_when_the_portal_offers_it() {
        assert_eq!(wayland_cursor_mode(true, true), CursorMode::Metadata);
        assert_eq!(wayland_cursor_mode(true, false), CursorMode::Embedded);
        assert_eq!(wayland_cursor_mode(false, false), CursorMode::Hidden);
    }

    #[test]
    fn the_cursor_metadata_request_is_a_valid_parameter() {
        let bytes = cursor_meta_param().unwrap();
        assert!(spa::pod::Pod::from_bytes(&bytes).is_some());
    }
}

#[cfg(test)]
mod wayland_share_place_tests {
    use super::{WaylandSharePlace, record_wayland_share_place, take_wayland_share_place};

    #[test]
    fn a_share_place_is_read_once() {
        let place = WaylandSharePlace {
            position: Some((1920, 0)),
            size: Some((1920, 1080)),
        };
        record_wayland_share_place(place);
        assert_eq!(take_wayland_share_place(), Some(place));
        // A later start never reads an earlier share.
        assert_eq!(take_wayland_share_place(), None);
    }
}

#[cfg(test)]
mod die_with_parent_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const ROLE: &str = "CAP_DIE_WITH_PARENT_ROLE";

    fn gone(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z')),
            Err(_) => true,
        }
    }

    #[test]
    fn the_child_dies_with_its_parent() {
        if std::env::var(ROLE).is_ok() {
            let mut sleeper = Command::new("sleep");
            sleeper.arg("30").stdin(Stdio::null());
            die_with_parent(&mut sleeper);
            let sleeper = sleeper.spawn().unwrap();
            println!("SLEEPER {}", sleeper.id());
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let name = module_path!().split_once("::").unwrap().1.to_owned()
            + "::the_child_dies_with_its_parent";
        let mut parent = Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(ROLE, "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let sleeper: u32 = BufReader::new(parent.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .find_map(|line| {
                line.rsplit_once("SLEEPER ")
                    .and_then(|(_, pid)| pid.trim().parse().ok())
            })
            .expect("the parent started the child");
        assert!(!gone(sleeper));
        parent.kill().unwrap();
        parent.wait().unwrap();
        let waited = Instant::now();
        while !gone(sleeper) && waited.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let died = gone(sleeper);
        if !died {
            unsafe { libc::kill(sleeper as i32, libc::SIGKILL) };
        }
        assert!(died, "the child outlived its parent");
    }
}
