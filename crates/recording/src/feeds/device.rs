//! A connected phone or tablet as a recording source.
//!
//! One feed lives for the whole recording; each Studio segment attaches its
//! own queues and detaches when it ends, so pausing never restarts the
//! device. Video and audio from the device carry the device's own clock, and
//! both are mapped onto the host timeline through one [`DeviceClock`] so they
//! stay aligned with each other and with the microphone.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use cap_device_capture::{
    DeviceClock, DeviceDescriptor, DevicePlatform, android,
    pcm::{PcmFormat, StereoF32},
};
use cap_media_info::{AudioInfo, VideoInfo};
use cap_timestamp::Timestamp;
use ffmpeg::format::Pixel;
use futures::channel::mpsc;
use tracing::{debug, info, warn};

use crate::output_pipeline::{
    AudioFrame, AudioSource, PipelineBuildScope, SetupCtx, VideoFrame, VideoSource,
    spawn_capture_task,
};
use futures::{FutureExt, SinkExt, StreamExt, future::BoxFuture};

const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(12);
const KEYFRAME_WATCHDOG: Duration = Duration::from_secs(3);
const KEYFRAME_GRACE: Duration = Duration::from_millis(400);
const KEYFRAME_REQUEST_GAP: Duration = Duration::from_secs(1);

#[derive(Default)]
struct KeyframeState {
    last_keyframe: Option<Instant>,
    wanted_since: Option<Instant>,
    last_request: Option<Instant>,
}

impl KeyframeState {
    fn should_request(&self, now: Instant) -> bool {
        if self
            .last_request
            .is_some_and(|at| now.saturating_duration_since(at) < KEYFRAME_REQUEST_GAP)
        {
            return false;
        }
        let stale = self
            .last_keyframe
            .is_none_or(|at| now.saturating_duration_since(at) > KEYFRAME_WATCHDOG);
        let overdue = self
            .wanted_since
            .is_some_and(|at| now.saturating_duration_since(at) > KEYFRAME_GRACE);
        stale || overdue
    }
}
pub const DEVICE_AUDIO_RATE: u32 = 48_000;
pub const DEVICE_FPS: u32 = 60;

#[derive(Clone)]
pub struct EncodedVideoPacket {
    pub data: Arc<Vec<u8>>,
    pub keyframe: bool,
    pub timestamp: Timestamp,
    /// A copy the pipeline made to hold a still picture until Stop. Encoded
    /// data cannot be shown twice, so the muxer uses it only to stretch the
    /// previous packet's duration.
    pub tail: bool,
}

impl VideoFrame for EncodedVideoPacket {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    fn duplicate(&self) -> Option<Self> {
        Some(Self {
            tail: true,
            ..self.clone()
        })
    }
}

const GOP_MAX_BYTES: usize = 48 * 1024 * 1024;
const GOP_MAX_PACKETS: usize = 900;

/// The device's current group of pictures: the last keyframe and everything
/// after it. A segment that starts mid-group gets it replayed, stamped at its
/// first instant, so the decoder rebuilds the current picture at once instead
/// of the segment waiting for the device's next keyframe.
#[derive(Default)]
struct GopBuffer {
    packets: Vec<EncodedVideoPacket>,
    bytes: usize,
}

impl GopBuffer {
    fn push(&mut self, packet: EncodedVideoPacket) -> bool {
        if packet.keyframe {
            self.packets.clear();
            self.bytes = 0;
        } else if self.packets.is_empty() {
            return false;
        }
        if self.packets.len() >= GOP_MAX_PACKETS || self.bytes + packet.data.len() > GOP_MAX_BYTES {
            self.packets.clear();
            self.bytes = 0;
            return true;
        }
        self.bytes += packet.data.len();
        self.packets.push(packet);
        false
    }

    fn replay_at(&self, at: Timestamp) -> Vec<EncodedVideoPacket> {
        self.packets
            .iter()
            .map(|packet| EncodedVideoPacket {
                data: packet.data.clone(),
                keyframe: packet.keyframe,
                timestamp: at,
                tail: false,
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceVideoKind {
    Native,
    H264,
}

#[derive(Default)]
struct Sinks {
    #[cfg(target_os = "macos")]
    native: Option<flume::Sender<crate::output_pipeline::DeviceNativeFrame>>,
    /// The device's latest picture. An iPhone sends nothing while its screen
    /// is still, so a segment starts from this one.
    #[cfg(target_os = "macos")]
    last_native: Option<crate::output_pipeline::DeviceNativeFrame>,
    /// Mach time of the picture a segment was started from; anything the
    /// device captured before it is older than what was already sent.
    #[cfg(target_os = "macos")]
    native_floor: Option<u64>,
    #[cfg(target_os = "macos")]
    native_sent: Option<u64>,
    packets: Option<flume::Sender<EncodedVideoPacket>>,
    gop: GopBuffer,
    /// The instant a segment was started from its buffered pictures; packets
    /// captured before it are stamped no earlier, so the track never goes
    /// backwards.
    packet_floor: Option<Instant>,
    awaiting_keyframe: bool,
    attached_at: Option<Instant>,
    start_gate: Option<crate::RecordingStartGate>,
    audio: Option<mpsc::Sender<AudioFrame>>,
}

struct Shared {
    sinks: Mutex<Sinks>,
    clock: Mutex<DeviceClock>,
    h264_config: Mutex<Option<Vec<u8>>>,
    size: Mutex<Option<(u32, u32)>>,
    keyframes: Mutex<KeyframeState>,
    stopped: AtomicBool,
    disconnected: AtomicBool,
    size_changed: AtomicBool,
    audio_stamps: Mutex<AudioStamps>,
    video_frames: AtomicU64,
    video_dropped: AtomicU64,
    audio_frames: AtomicU64,
    audio_dropped: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        Self {
            sinks: Mutex::new(Sinks::default()),
            clock: Mutex::new(DeviceClock::new(Instant::now(), Duration::ZERO)),
            h264_config: Mutex::new(None),
            size: Mutex::new(None),
            keyframes: Mutex::new(KeyframeState::default()),
            stopped: AtomicBool::new(false),
            disconnected: AtomicBool::new(false),
            size_changed: AtomicBool::new(false),
            audio_stamps: Mutex::new(AudioStamps::new(android::AndroidSession::AUDIO_SAMPLE_RATE)),
            video_frames: AtomicU64::new(0),
            video_dropped: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            audio_dropped: AtomicU64::new(0),
        }
    }

    fn want_keyframe(&self) {
        let mut keyframes = self.keyframes();
        if keyframes.wanted_since.is_none() {
            keyframes.wanted_since = Some(Instant::now());
        }
    }

    fn keyframes(&self) -> std::sync::MutexGuard<'_, KeyframeState> {
        self.keyframes.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sinks(&self) -> std::sync::MutexGuard<'_, Sinks> {
        self.sinks.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send_audio(&self, audio: StereoF32, timestamp: Timestamp) {
        if audio.frames() == 0 {
            return;
        }
        let mut sinks = self.sinks();
        let Some(tx) = sinks.audio.as_mut() else {
            return;
        };
        let frame = stereo_frame(&audio);
        match tx.try_send(AudioFrame::new(frame, timestamp)) {
            Ok(()) => {
                self.audio_frames.fetch_add(1, Ordering::Relaxed);
            }
            Err(err) if err.is_disconnected() => sinks.audio = None,
            Err(_) => {
                self.audio_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn start_ios_session(
    unique_id: &str,
    shared: &Arc<Shared>,
    capture_audio: bool,
) -> anyhow::Result<cap_device_capture::ios::IosCaptureSession> {
    use cap_device_capture::ios;
    use cap_timestamp::MachAbsoluteTimestamp;

    let video_shared = shared.clone();
    let host_timestamp = |host_time: Option<u64>| -> Timestamp {
        let now = cidre::mach::abs_time();
        match host_time {
            Some(t) if t <= now && now - t < 2_000_000_000 => {
                Timestamp::MachAbsoluteTime(MachAbsoluteTimestamp::new(t))
            }
            _ => Timestamp::MachAbsoluteTime(MachAbsoluteTimestamp::new(now)),
        }
    };
    let on_video = move |sample: ios::VideoSample| {
        if video_shared.stopped.load(Ordering::Relaxed) {
            return;
        }
        *video_shared.size.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((sample.width, sample.height));
        let timestamp = host_timestamp(sample.host_time);
        let mach = match timestamp {
            Timestamp::MachAbsoluteTime(t) => Some(t),
            _ => None,
        };
        let frame =
            crate::output_pipeline::DeviceNativeFrame(crate::output_pipeline::NativeCameraFrame {
                sample_buf: sample.sample_buf,
                timestamp,
            });
        let mut sinks = video_shared.sinks();
        sinks.last_native = crate::output_pipeline::VideoFrame::duplicate(&frame);
        if let (Some(floor), Some(at)) = (sinks.native_floor, mach)
            && at.raw() <= floor
        {
            return;
        }
        let Some(tx) = sinks.native.as_ref() else {
            return;
        };
        match tx.try_send(frame) {
            Ok(()) => {
                video_shared.video_frames.fetch_add(1, Ordering::Relaxed);
                if let Some(at) = mach {
                    sinks.native_sent = Some(at.raw());
                }
            }
            Err(flume::TrySendError::Disconnected(_)) => sinks.native = None,
            Err(flume::TrySendError::Full(_)) => {
                video_shared.video_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    };

    let on_audio: Option<Box<dyn FnMut(ios::AudioSample) + Send>> = capture_audio.then(|| {
        let audio_shared = shared.clone();
        Box::new(move |sample: ios::AudioSample| {
            if audio_shared.stopped.load(Ordering::Relaxed) {
                return;
            }
            let timestamp = host_timestamp(sample.host_time);
            audio_shared.send_audio(sample.audio, timestamp);
        }) as Box<dyn FnMut(ios::AudioSample) + Send>
    });

    ios::IosCaptureSession::start(unique_id, on_video, on_audio).map_err(|e| anyhow!("{e}"))
}

type AndroidStart = (
    android::AndroidSession,
    Vec<std::thread::JoinHandle<()>>,
    bool,
);

fn start_android_session(
    serial: &str,
    options: android::SessionOptions,
    shared: &Arc<Shared>,
) -> anyhow::Result<AndroidStart> {
    let mut session = android::start_session(serial, options).map_err(|e| anyhow!("{e}"))?;
    let video_rx = session
        .video
        .take()
        .ok_or_else(|| anyhow!("Device video stream missing"))?;
    let audio_rx = session.audio.take();
    let has_audio = audio_rx.is_some();

    shared.disconnected.store(false, Ordering::Release);
    let mut threads = Vec::new();
    let video_shared = shared.clone();
    threads.push(
        std::thread::Builder::new()
            .name("cap-device-video".into())
            .spawn(move || android_video_loop(video_rx, video_shared))
            .context("device video thread")?,
    );
    if let Some(audio_rx) = audio_rx {
        let audio_shared = shared.clone();
        threads.push(
            std::thread::Builder::new()
                .name("cap-device-audio".into())
                .spawn(move || android_audio_loop(audio_rx, audio_shared))
                .context("device audio thread")?,
        );
    }
    Ok((session, threads, has_audio))
}

enum Reconnect {
    #[cfg(target_os = "macos")]
    Ios {
        native_id: String,
        unique_id: String,
        capture_audio: bool,
    },
    Android {
        serial: String,
        options: android::SessionOptions,
    },
}

const RECONNECT_POLL: Duration = Duration::from_millis(500);
const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(10);

fn spawn_supervisor(feed: &Arc<DeviceFeed>, reconnect: Reconnect) {
    let feed = Arc::downgrade(feed);
    let spawned = std::thread::Builder::new()
        .name("cap-device-reconnect".into())
        .spawn(move || supervise(feed, reconnect));
    if let Err(err) = spawned {
        warn!(%err, "device reconnect watcher did not start");
    }
}

/// Brings a device back into the recording after it was unplugged: the lost
/// session is stopped, and once the same device is ready again a new session
/// feeds the same tracks, so the last picture is held across the gap.
fn supervise(feed: Weak<DeviceFeed>, reconnect: Reconnect) {
    let Some(shared) = feed.upgrade().map(|feed| feed.shared.clone()) else {
        return;
    };
    let mut retry = Retry::default();
    #[cfg(target_os = "macos")]
    let mut capturing = match &reconnect {
        Reconnect::Ios { unique_id, .. } => Some(unique_id.clone()),
        Reconnect::Android { .. } => None,
    };
    loop {
        std::thread::sleep(RECONNECT_POLL);
        if shared.stopped.load(Ordering::Acquire) || feed.strong_count() == 0 {
            return;
        }
        let lost = shared.disconnected.load(Ordering::Acquire);
        match &reconnect {
            #[cfg(target_os = "macos")]
            Reconnect::Ios {
                native_id,
                capture_audio,
                ..
            } => {
                if !lost {
                    let present = capturing
                        .as_deref()
                        .is_some_and(cap_device_capture::ios::capture_device_present);
                    if !present {
                        warn!("device unplugged during the recording");
                        shared.disconnected.store(true, Ordering::Release);
                        stop_current(&feed);
                    }
                    continue;
                }
                if !retry.due() {
                    continue;
                }
                let Some(unique_id) = cap_device_capture::ios::capture_unique_id(native_id) else {
                    continue;
                };
                match start_ios_session(&unique_id, &shared, *capture_audio) {
                    Ok(session) => {
                        if !resume(&feed, Backend::Ios(session), Vec::new()) {
                            return;
                        }
                        capturing = Some(unique_id);
                        retry = Retry::default();
                    }
                    Err(err) => {
                        debug!(%err, "device is back but did not start yet");
                        retry.failed();
                    }
                }
            }
            Reconnect::Android { serial, options } => {
                if shared.size_changed.load(Ordering::Acquire) {
                    stop_current(&feed);
                    return;
                }
                if !lost || !retry.due() {
                    continue;
                }
                let id = DeviceDescriptor::id_for(DevicePlatform::Android, serial);
                let ready = android::list_devices()
                    .iter()
                    .any(|d| d.id == id && d.status.is_ready());
                if !ready {
                    continue;
                }
                stop_current(&feed);
                shared
                    .clock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .relink();
                match start_android_session(serial, *options, &shared) {
                    Ok((session, threads, _)) => {
                        if !resume(&feed, Backend::Android(session), threads) {
                            return;
                        }
                        retry = Retry::default();
                    }
                    Err(err) => {
                        debug!(%err, "device is back but did not start yet");
                        shared.disconnected.store(true, Ordering::Release);
                        retry.failed();
                    }
                }
            }
        }
    }
}

/// Waits longer after each failed restart, so a phone that keeps refusing to
/// start is not pushed a capture server twice a second.
#[derive(Default)]
struct Retry {
    failures: u32,
    next: Option<Instant>,
}

impl Retry {
    fn due(&self) -> bool {
        self.next.is_none_or(|next| Instant::now() >= next)
    }

    fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
        let wait = RECONNECT_POLL
            .saturating_mul(1 << self.failures.min(5))
            .min(RECONNECT_BACKOFF_MAX);
        self.next = Some(Instant::now() + wait);
    }
}

/// Stops the running session while the feed is kept alive: were this the
/// last reference, dropping it first would join capture threads that only end
/// once that session is stopped.
fn stop_current(feed: &Weak<DeviceFeed>) {
    let Some(feed) = feed.upgrade() else {
        return;
    };
    let backend = feed
        .backend
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    stop_backend(backend);
}

fn stop_backend(backend: Option<Backend>) {
    match backend {
        #[cfg(target_os = "macos")]
        Some(Backend::Ios(session)) => session.stop(),
        Some(Backend::Android(session)) => session.stop(),
        None => {}
    }
}

/// Hands a restarted session to the feed. A feed that is gone or stopped
/// meanwhile gets nothing, and the session is stopped.
fn resume(
    feed: &Weak<DeviceFeed>,
    session: Backend,
    threads: Vec<std::thread::JoinHandle<()>>,
) -> bool {
    match feed.upgrade() {
        Some(feed) => feed.resume_with(session, threads),
        None => {
            stop_backend(Some(session));
            false
        }
    }
}

fn stereo_frame(audio: &StereoF32) -> ffmpeg::frame::Audio {
    let mut frame = ffmpeg::frame::Audio::new(
        ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
        audio.frames(),
        ffmpeg::ChannelLayout::STEREO,
    );
    frame.set_rate(audio.sample_rate);
    for (plane, samples) in [&audio.left, &audio.right].into_iter().enumerate() {
        for (dst, sample) in frame.data_mut(plane).chunks_exact_mut(4).zip(samples) {
            dst.copy_from_slice(&sample.to_ne_bytes());
        }
    }
    frame
}

enum Backend {
    #[cfg(target_os = "macos")]
    Ios(cap_device_capture::ios::IosCaptureSession),
    Android(android::AndroidSession),
}

pub struct DeviceFeed {
    descriptor: DeviceDescriptor,
    kind: DeviceVideoKind,
    has_audio: bool,
    shared: Arc<Shared>,
    backend: Mutex<Option<Backend>>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl std::fmt::Debug for DeviceFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceFeed")
            .field("id", &self.descriptor.id)
            .field("kind", &self.kind)
            .finish()
    }
}

static OPEN_FEEDS: Mutex<Vec<(String, Weak<Shared>)>> = Mutex::new(Vec::new());

fn register_open(id: &str, shared: &Arc<Shared>) {
    let mut feeds = OPEN_FEEDS.lock().unwrap_or_else(|e| e.into_inner());
    feeds.retain(|(_, feed)| feed.strong_count() > 0);
    feeds.push((id.to_string(), Arc::downgrade(shared)));
}

/// Whether a recording of device `id` lost its capture stream while the
/// device may still be listed as connected, as when the capture server on the
/// phone exits.
pub fn capture_lost(id: &str) -> bool {
    let feeds = OPEN_FEEDS.lock().unwrap_or_else(|e| e.into_inner());
    feeds
        .iter()
        .filter(|(feed_id, _)| feed_id == id)
        .filter_map(|(_, feed)| feed.upgrade())
        .any(|shared| {
            shared.disconnected.load(Ordering::Acquire) && !shared.stopped.load(Ordering::Acquire)
        })
}

pub struct DeviceFeedOptions {
    pub capture_audio: bool,
    pub max_fps: u32,
}

impl DeviceFeed {
    /// Starts capturing the device and waits for its first picture, so the
    /// recording knows the size before any track is set up.
    pub async fn open(id: &str, options: DeviceFeedOptions) -> anyhow::Result<Arc<Self>> {
        let (platform, native_id) =
            DeviceDescriptor::parse_id(id).ok_or_else(|| anyhow!("Not a device id: {id}"))?;
        let native_id = native_id.to_string();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || {
            let descriptor = cap_device_capture::list_devices()
                .into_iter()
                .find(|d| d.id == id)
                .ok_or_else(|| anyhow!("The device is not connected"))?;
            if !descriptor.status.is_ready() {
                bail!(
                    "The device is not ready to record ({:?})",
                    descriptor.status
                );
            }
            let feed = match platform {
                DevicePlatform::Android => Self::open_android(descriptor, &native_id, options),
                DevicePlatform::Ios => Self::open_ios(descriptor, &native_id, options),
            }?;
            register_open(&id, &feed.shared);
            Ok(feed)
        })
        .await
        .context("device open task")?
    }

    #[cfg(target_os = "macos")]
    fn open_ios(
        descriptor: DeviceDescriptor,
        native_id: &str,
        options: DeviceFeedOptions,
    ) -> anyhow::Result<Arc<Self>> {
        let unique_id = cap_device_capture::ios::capture_unique_id(native_id)
            .ok_or_else(|| anyhow!("The device's screen is not available yet"))?;
        let shared = Arc::new(Shared::new());
        let session = start_ios_session(&unique_id, &shared, options.capture_audio)?;

        let feed = Arc::new(Self {
            descriptor,
            kind: DeviceVideoKind::Native,
            has_audio: options.capture_audio,
            shared,
            backend: Mutex::new(Some(Backend::Ios(session))),
            threads: Mutex::new(Vec::new()),
        });
        feed.wait_for_size()?;
        spawn_supervisor(
            &feed,
            Reconnect::Ios {
                native_id: native_id.to_string(),
                unique_id,
                capture_audio: options.capture_audio,
            },
        );
        Ok(feed)
    }

    #[cfg(not(target_os = "macos"))]
    fn open_ios(
        _descriptor: DeviceDescriptor,
        _native_id: &str,
        _options: DeviceFeedOptions,
    ) -> anyhow::Result<Arc<Self>> {
        bail!("Recording an iPhone or iPad needs a Mac")
    }

    fn open_android(
        descriptor: DeviceDescriptor,
        serial: &str,
        options: DeviceFeedOptions,
    ) -> anyhow::Result<Arc<Self>> {
        let session_options = android::SessionOptions {
            max_size: 0,
            max_fps: options.max_fps.clamp(15, 60),
            video_bit_rate: 16_000_000,
            audio: options.capture_audio,
        };
        let shared = Arc::new(Shared::new());
        let (session, threads, has_audio) =
            start_android_session(serial, session_options, &shared)?;

        let feed = Arc::new(Self {
            descriptor,
            kind: DeviceVideoKind::H264,
            has_audio,
            shared,
            backend: Mutex::new(Some(Backend::Android(session))),
            threads: Mutex::new(threads),
        });
        feed.wait_for_size()?;
        let deadline = Instant::now() + FIRST_FRAME_TIMEOUT;
        while feed.h264_config().is_none() {
            if Instant::now() > deadline || feed.shared.disconnected.load(Ordering::Relaxed) {
                bail!("The device did not start sending video");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let watchdog = Arc::downgrade(&feed);
        let spawned = std::thread::Builder::new()
            .name("cap-device-keyframes".into())
            .spawn(move || keyframe_watchdog(watchdog));
        if let Err(err) = spawned {
            warn!(%err, "device keyframe watchdog did not start");
        }
        spawn_supervisor(
            &feed,
            Reconnect::Android {
                serial: serial.to_string(),
                options: session_options,
            },
        );
        Ok(feed)
    }

    /// Puts a restarted session in place. False when the recording stopped
    /// meanwhile; the new session is stopped then.
    fn resume_with(&self, session: Backend, threads: Vec<std::thread::JoinHandle<()>>) -> bool {
        let mut backend = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.stopped.load(Ordering::Acquire) {
            drop(backend);
            match session {
                #[cfg(target_os = "macos")]
                Backend::Ios(session) => session.stop(),
                Backend::Android(session) => session.stop(),
            }
            return false;
        }
        *backend = Some(session);
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(threads);
        drop(backend);
        {
            let mut sinks = self.shared.sinks();
            sinks.awaiting_keyframe = true;
        }
        self.shared.want_keyframe();
        #[cfg(target_os = "macos")]
        if matches!(self.kind, DeviceVideoKind::Native) {
            self.shared.disconnected.store(false, Ordering::Release);
        }
        if !self.shared.disconnected.load(Ordering::Acquire) {
            info!(device = %self.descriptor.id, "device is back in the recording");
        }
        true
    }

    fn wait_for_size(&self) -> anyhow::Result<()> {
        let deadline = Instant::now() + FIRST_FRAME_TIMEOUT;
        loop {
            if self.size().is_some() {
                return Ok(());
            }
            if Instant::now() > deadline || self.shared.disconnected.load(Ordering::Relaxed) {
                self.stop();
                bail!("The device did not send a picture. Unlock it and try again.");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn descriptor(&self) -> &DeviceDescriptor {
        &self.descriptor
    }

    pub fn recorded_device(&self) -> cap_project::RecordedDevice {
        let d = &self.descriptor;
        cap_project::RecordedDevice {
            platform: match d.platform {
                DevicePlatform::Ios => "ios".to_string(),
                DevicePlatform::Android => "android".to_string(),
            },
            name: d.name.clone(),
            manufacturer: d.manufacturer.clone(),
            model: d.model.clone(),
            product_type: d.product_type.clone(),
            screen_size: d.screen_size.or_else(|| self.size()),
            tablet: d.tablet,
        }
    }

    pub fn kind(&self) -> DeviceVideoKind {
        self.kind
    }

    pub fn has_audio(&self) -> bool {
        self.has_audio
    }

    pub fn size(&self) -> Option<(u32, u32)> {
        *self.shared.size.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn h264_config(&self) -> Option<Vec<u8>> {
        self.shared
            .h264_config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_disconnected(&self) -> bool {
        self.shared.disconnected.load(Ordering::Relaxed)
    }

    pub fn video_info(&self) -> VideoInfo {
        let (width, height) = self.size().unwrap_or((1080, 1920));
        let pixel = match self.kind {
            DeviceVideoKind::Native => Pixel::NV12,
            DeviceVideoKind::H264 => Pixel::YUV420P,
        };
        VideoInfo::from_raw_ffmpeg(pixel, width, height, DEVICE_FPS)
    }

    pub fn audio_info(&self) -> AudioInfo {
        AudioInfo::new_raw(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            DEVICE_AUDIO_RATE,
            2,
        )
    }

    #[cfg(target_os = "macos")]
    /// A queue of the device's pictures for one segment. It starts with the
    /// device's latest picture, stamped when the segment starts (when its
    /// start gate opens, if it has one), so a still screen is not missing
    /// from the start of the segment.
    pub fn attach_native(
        &self,
        start_gate: Option<crate::RecordingStartGate>,
    ) -> flume::Receiver<crate::output_pipeline::DeviceNativeFrame> {
        let (tx, rx) = flume::bounded(120);
        {
            let mut sinks = self.shared.sinks();
            sinks.native = Some(tx);
            sinks.native_floor = None;
            sinks.native_sent = None;
        }
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("cap-device-first-picture".into())
            .spawn(move || {
                let Some(started) = wait_for_start(&shared, start_gate.as_ref()) else {
                    return;
                };
                let now = started.mach_absolute_time();
                let mut sinks = shared.sinks();
                if sinks.native_sent.is_some_and(|sent| sent >= now.raw()) {
                    return;
                }
                let Some(last) = sinks.last_native.take() else {
                    return;
                };
                let first = crate::output_pipeline::DeviceNativeFrame(
                    crate::output_pipeline::NativeCameraFrame {
                        sample_buf: last.0.sample_buf.clone(),
                        timestamp: Timestamp::MachAbsoluteTime(now),
                    },
                );
                sinks.last_native = Some(last);
                sinks.native_floor = Some(now.raw());
                if let Some(tx) = sinks.native.as_ref()
                    && tx.try_send(first).is_ok()
                {
                    shared.video_frames.fetch_add(1, Ordering::Relaxed);
                }
            });
        if let Err(err) = spawned {
            warn!(%err, "device first picture thread did not start");
        }
        rx
    }

    pub fn attach_packets(
        &self,
        start_gate: Option<crate::RecordingStartGate>,
    ) -> flume::Receiver<EncodedVideoPacket> {
        let (tx, rx) = flume::bounded(240);
        let gated = start_gate.as_ref().is_some_and(|gate| !gate.is_armed());
        {
            let mut sinks = self.shared.sinks();
            sinks.packets = Some(tx);
            sinks.packet_floor = None;
            sinks.awaiting_keyframe = true;
            sinks.attached_at = Some(Instant::now());
            sinks.start_gate = start_gate.clone().filter(|_| gated);
        }
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("cap-device-first-picture".into())
            .spawn(move || {
                let Some(started) = wait_for_start(&shared, start_gate.as_ref()) else {
                    return;
                };
                let mut sinks = shared.sinks();
                if !sinks.awaiting_keyframe || sinks.packets.is_none() {
                    return;
                }
                let at = started.instant();
                let replay = sinks.gop.replay_at(Timestamp::Instant(at));
                if replay.is_empty() {
                    return;
                }
                sinks.start_gate = None;
                sinks.awaiting_keyframe = false;
                sinks.packet_floor = Some(at);
                debug!(
                    replayed = replay.len(),
                    "device video starts from the buffered picture when the segment starts"
                );
                send_packets(&shared, &mut sinks, replay);
            });
        if let Err(err) = spawned {
            warn!(%err, "device first picture thread did not start");
        }
        rx
    }

    pub fn attach_audio(&self) -> mpsc::Receiver<AudioFrame> {
        let (tx, rx) = mpsc::channel(256);
        self.shared.sinks().audio = Some(tx);
        rx
    }

    pub fn detach(&self) {
        self.detach_video();
        self.detach_audio();
    }

    pub fn detach_video(&self) {
        let mut sinks = self.shared.sinks();
        #[cfg(target_os = "macos")]
        {
            sinks.native = None;
            sinks.native_floor = None;
            sinks.native_sent = None;
        }
        sinks.packets = None;
        sinks.start_gate = None;
    }

    /// Ends the segment's device audio. Sound still held while a new run of
    /// stamps settles goes to the segment first, at its own place.
    pub fn detach_audio(&self) {
        let held = self
            .shared
            .audio_stamps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush();
        for (audio, at) in held {
            self.shared.send_audio(audio, Timestamp::Instant(at));
        }
        self.shared.sinks().audio = None;
    }

    fn request_keyframe(&self) {
        debug!("requesting a device keyframe");
        {
            let mut keyframes = self.shared.keyframes();
            keyframes.last_request = Some(Instant::now());
        }
        if let Some(Backend::Android(session)) = self
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            && let Err(err) = session.request_keyframe()
        {
            debug!(%err, "device keyframe request failed");
        }
    }

    pub fn stop(&self) {
        if self.shared.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.detach();
        let backend = self
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match backend {
            #[cfg(target_os = "macos")]
            Some(Backend::Ios(session)) => session.stop(),
            Some(Backend::Android(session)) => session.stop(),
            None => {}
        }
        for handle in self
            .threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            if handle.join().is_err() {
                warn!("device capture thread panicked");
            }
        }
        info!(
            device = %self.descriptor.id,
            video_frames = self.shared.video_frames.load(Ordering::Relaxed),
            video_dropped = self.shared.video_dropped.load(Ordering::Relaxed),
            audio_frames = self.shared.audio_frames.load(Ordering::Relaxed),
            audio_dropped = self.shared.audio_dropped.load(Ordering::Relaxed),
            "device capture stopped"
        );
    }
}

impl Drop for DeviceFeed {
    fn drop(&mut self) {
        // The last reference often goes away on an async worker; stopping
        // waits on the device, so the worker's other tasks move off it first.
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| self.stop());
            }
            _ => self.stop(),
        }
    }
}

pub struct DeviceVideoSourceConfig<T> {
    pub feed: Arc<DeviceFeed>,
    pub info: VideoInfo,
    pub rx: flume::Receiver<T>,
    pub stop_mark: StopMark,
}

/// When a segment's device video was told to stop. The muxer holds the last
/// picture until then, since a still phone screen sends no frames.
pub type StopMark = Arc<std::sync::OnceLock<cap_timestamp::Timestamps>>;

/// A segment's video from a device feed. Stopping it detaches the segment
/// from the feed, so the track ends where the segment does instead of
/// draining frames the device keeps sending.
pub struct DeviceVideoSource<T> {
    feed: Arc<DeviceFeed>,
    info: VideoInfo,
    stop_mark: StopMark,
    _frame: std::marker::PhantomData<T>,
}

impl<T: VideoFrame> VideoSource for DeviceVideoSource<T> {
    type Config = DeviceVideoSourceConfig<T>;
    type Frame = T;

    async fn setup(
        config: Self::Config,
        mut video_tx: mpsc::Sender<Self::Frame>,
        _: &mut SetupCtx,
    ) -> anyhow::Result<Self> {
        let cancellation = PipelineBuildScope::current().map(|scope| scope.cancellation());
        let rx = config.rx;
        spawn_capture_task(async move {
            let forward = async move {
                while let Ok(frame) = rx.recv_async().await {
                    if video_tx.send(frame).await.is_err() {
                        break;
                    }
                }
            };
            match cancellation {
                Some(cancellation) => {
                    tokio::select! {
                        _ = cancellation.cancelled() => {}
                        _ = forward => {}
                    }
                }
                None => forward.await,
            }
        });
        Ok(Self {
            feed: config.feed,
            info: config.info,
            stop_mark: config.stop_mark,
            _frame: std::marker::PhantomData,
        })
    }

    fn video_info(&self) -> VideoInfo {
        self.info
    }

    fn stop(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
        let _ = self.stop_mark.set(cap_timestamp::Timestamps::now());
        self.feed.detach_video();
        futures::future::ready(Ok(())).boxed()
    }
}

pub struct DeviceAudioSourceConfig {
    pub feed: Arc<DeviceFeed>,
    pub rx: mpsc::Receiver<AudioFrame>,
}

pub struct DeviceAudioSource {
    feed: Arc<DeviceFeed>,
    info: AudioInfo,
    forwarded: Option<tokio::sync::oneshot::Receiver<()>>,
}

const AUDIO_HANDOVER_WAIT: Duration = Duration::from_millis(200);

impl AudioSource for DeviceAudioSource {
    type Config = DeviceAudioSourceConfig;

    fn setup(
        config: Self::Config,
        mut tx: mpsc::Sender<AudioFrame>,
        _: &mut SetupCtx,
    ) -> impl std::future::Future<Output = anyhow::Result<Self>> + Send + 'static {
        let cancellation = PipelineBuildScope::current().map(|scope| scope.cancellation());
        let mut rx = config.rx;
        let (forwarded_tx, forwarded) = tokio::sync::oneshot::channel();
        spawn_capture_task(async move {
            let forward = async move {
                while let Some(frame) = rx.next().await {
                    if tx.send(frame).await.is_err() {
                        break;
                    }
                }
            };
            match cancellation {
                Some(cancellation) => {
                    tokio::select! {
                        _ = cancellation.cancelled() => {}
                        _ = forward => {}
                    }
                }
                None => forward.await,
            }
            let _ = forwarded_tx.send(());
        });
        let info = config.feed.audio_info();
        let feed = config.feed;
        async move {
            Ok(Self {
                feed,
                info,
                forwarded: Some(forwarded),
            })
        }
    }

    fn audio_info(&self) -> AudioInfo {
        self.info
    }

    /// Sound still held while a run of stamps settles is handed to the
    /// segment, and passed on, before the track takes its last read.
    async fn finish_capture(&mut self) {
        self.feed.detach_audio();
        if let Some(forwarded) = self.forwarded.take() {
            let _ = tokio::time::timeout(AUDIO_HANDOVER_WAIT, forwarded).await;
        }
    }

    fn stop(&mut self) -> impl std::future::Future<Output = anyhow::Result<()>> + Send {
        self.feed.detach_audio();
        async { Ok(()) }
    }
}

fn wait_for_start(
    shared: &Shared,
    start_gate: Option<&crate::RecordingStartGate>,
) -> Option<cap_timestamp::Timestamps> {
    let deadline = Instant::now() + crate::output_pipeline::START_GATE_FAILSAFE;
    while start_gate.is_some_and(|gate| !gate.is_armed()) && Instant::now() < deadline {
        if shared.stopped.load(Ordering::Relaxed) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if shared.stopped.load(Ordering::Relaxed) {
        return None;
    }
    Some(
        start_gate
            .and_then(|gate| gate.armed_at())
            .unwrap_or_else(cap_timestamp::Timestamps::now),
    )
}

fn send_packets(shared: &Shared, sinks: &mut Sinks, batch: Vec<EncodedVideoPacket>) {
    let Some(tx) = sinks.packets.clone() else {
        return;
    };
    for packet in batch {
        match tx.try_send(packet) {
            Ok(()) => {
                shared.video_frames.fetch_add(1, Ordering::Relaxed);
            }
            Err(flume::TrySendError::Disconnected(_)) => {
                sinks.packets = None;
                break;
            }
            Err(flume::TrySendError::Full(_)) => {
                shared.video_dropped.fetch_add(1, Ordering::Relaxed);
                sinks.awaiting_keyframe = true;
                break;
            }
        }
    }
}

fn android_video_loop(rx: std::sync::mpsc::Receiver<android::VideoEvent>, shared: Arc<Shared>) {
    let mut config: Option<Vec<u8>> = None;
    let mut order = cap_device_capture::StreamOrder::default();
    for event in rx {
        if shared.stopped.load(Ordering::Relaxed) {
            break;
        }
        match event {
            android::VideoEvent::Session { width, height } => {
                let mut size = shared.size.lock().unwrap_or_else(|e| e.into_inner());
                if size.is_some_and(|known| known != (width, height)) {
                    warn!(
                        ?size,
                        width,
                        height,
                        "device came back with another picture size; it stays out of this recording"
                    );
                    shared.size_changed.store(true, Ordering::Release);
                    break;
                }
                *size = Some((width, height));
            }
            android::VideoEvent::Config { data } => {
                *shared.h264_config.lock().unwrap_or_else(|e| e.into_inner()) = Some(data.clone());
                config = Some(data);
            }
            android::VideoEvent::Packet {
                data,
                pts_us,
                keyframe,
                arrival,
            } => {
                let mapped = order.next(
                    shared
                        .clock
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .observe_and_map(pts_us, arrival),
                );
                if keyframe {
                    let mut keyframes = shared.keyframes();
                    keyframes.last_keyframe = Some(Instant::now());
                    keyframes.wanted_since = None;
                }
                let data = if keyframe {
                    match config.as_ref() {
                        Some(config) if !data.starts_with(config) => {
                            let mut with_config = Vec::with_capacity(config.len() + data.len());
                            with_config.extend_from_slice(config);
                            with_config.extend_from_slice(&data);
                            with_config
                        }
                        _ => data,
                    }
                } else {
                    data
                };
                let mut packet = EncodedVideoPacket {
                    data: Arc::new(data),
                    keyframe,
                    timestamp: Timestamp::Instant(mapped),
                    tail: false,
                };
                let mut sinks = shared.sinks();
                if sinks.gop.push(packet.clone()) {
                    shared.want_keyframe();
                }
                if sinks.packets.is_none() {
                    continue;
                }
                if let Some(floor) = sinks.packet_floor {
                    packet.timestamp = Timestamp::Instant(mapped.max(floor));
                }
                if let Some(gate) = sinks.start_gate.as_ref() {
                    if !gate.is_armed() {
                        continue;
                    }
                    sinks.start_gate = None;
                    sinks.awaiting_keyframe = true;
                }
                let batch = if sinks.awaiting_keyframe {
                    let replay = sinks.gop.replay_at(packet.timestamp);
                    if replay.is_empty() {
                        shared.want_keyframe();
                        continue;
                    }
                    sinks.awaiting_keyframe = false;
                    debug!(
                        replayed = replay.len(),
                        waited_ms = sinks.attached_at.map(|at| at.elapsed().as_millis() as u64),
                        "device video starts from the buffered picture"
                    );
                    replay
                } else {
                    vec![packet]
                };
                send_packets(&shared, &mut sinks, batch);
            }
        }
    }
    shared.disconnected.store(true, Ordering::Release);
    debug!("device video stream ended");
}

const STAMP_HOLD: usize = 24;
const STAMP_WINDOW: usize = 64;
const STAMP_BREAK_S: f64 = 0.1;

/// Lays a phone's audio packets out by sample count. Each packet carries the
/// phone's stamp, but a session's first packets can be a packet or two off and
/// later ones now and then, and the recording keeps whatever the first packet
/// after a gap says for the rest of the take. So the timeline is anchored on
/// the median of many stamps: a new run is held until it has enough of them.
struct AudioStamps {
    rate: f64,
    start: Option<Instant>,
    samples: u64,
    offsets: VecDeque<f64>,
    held: Vec<(StereoF32, f64)>,
}

impl AudioStamps {
    fn new(sample_rate: u32) -> Self {
        Self {
            rate: f64::from(sample_rate.max(1)),
            start: None,
            samples: 0,
            offsets: VecDeque::with_capacity(STAMP_WINDOW),
            held: Vec::new(),
        }
    }

    fn median(&self) -> Option<f64> {
        if self.offsets.is_empty() {
            return None;
        }
        let mut sorted: Vec<f64> = self.offsets.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        Some(sorted[sorted.len() / 2])
    }

    fn at(&self, counted: f64, offset: f64) -> Instant {
        let start = self.start.unwrap_or_else(Instant::now);
        let secs = counted + offset;
        if secs >= 0.0 {
            start + Duration::from_secs_f64(secs)
        } else {
            start
                .checked_sub(Duration::from_secs_f64(-secs))
                .unwrap_or(start)
        }
    }

    /// Releases what is held, placed on the current anchor.
    fn flush(&mut self) -> Vec<(StereoF32, Instant)> {
        let offset = self.median().unwrap_or(0.0);
        let held = std::mem::take(&mut self.held);
        held.into_iter()
            .map(|(audio, counted)| {
                let at = self.at(counted, offset);
                (audio, at)
            })
            .collect()
    }

    /// Takes one packet; returns the packets that are ready, with their place
    /// on the timeline.
    fn push(&mut self, audio: StereoF32, stamped: Instant) -> Vec<(StereoF32, Instant)> {
        let start = *self.start.get_or_insert(stamped);
        let counted = self.samples as f64 / self.rate;
        let offset = match stamped.checked_duration_since(start) {
            Some(after) => after.as_secs_f64(),
            None => -start.duration_since(stamped).as_secs_f64(),
        } - counted;

        let mut ready = Vec::new();
        if self
            .median()
            .is_some_and(|median| (offset - median).abs() > STAMP_BREAK_S)
        {
            ready = self.flush();
            self.start = Some(stamped);
            self.samples = 0;
            self.offsets.clear();
            return self.push_more(ready, audio, 0.0, 0.0);
        }
        self.push_more(ready, audio, counted, offset)
    }

    fn push_more(
        &mut self,
        mut ready: Vec<(StereoF32, Instant)>,
        audio: StereoF32,
        counted: f64,
        offset: f64,
    ) -> Vec<(StereoF32, Instant)> {
        if self.offsets.len() == STAMP_WINDOW {
            self.offsets.pop_front();
        }
        self.offsets.push_back(offset);
        self.samples += audio.frames() as u64;
        if !self.held.is_empty() || self.offsets.len() < STAMP_HOLD {
            self.held.push((audio, counted));
            if self.offsets.len() >= STAMP_HOLD {
                ready.extend(self.flush());
            }
            return ready;
        }
        let at = self.at(counted, self.median().unwrap_or(offset));
        ready.push((audio, at));
        ready
    }
}

fn android_audio_loop(rx: std::sync::mpsc::Receiver<android::AudioPacket>, shared: Arc<Shared>) {
    let format = PcmFormat::S16LE_STEREO_48K;
    let mut order = cap_device_capture::StreamOrder::default();
    *shared
        .audio_stamps
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = AudioStamps::new(format.sample_rate);
    for packet in rx {
        if shared.stopped.load(Ordering::Relaxed) {
            break;
        }
        let mapped = order.next(
            shared
                .clock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .observe_and_map(packet.pts_us, packet.arrival),
        );
        if let Some(audio) = cap_device_capture::pcm::to_stereo_f32(&format, &[&packet.data]) {
            let ready = shared
                .audio_stamps
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(audio, mapped);
            for (audio, at) in ready {
                shared.send_audio(audio, Timestamp::Instant(at));
            }
        }
    }
    let held = shared
        .audio_stamps
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .flush();
    for (audio, at) in held {
        shared.send_audio(audio, Timestamp::Instant(at));
    }
}

fn keyframe_watchdog(feed: std::sync::Weak<DeviceFeed>) {
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let Some(feed) = feed.upgrade() else {
            return;
        };
        if feed.shared.stopped.load(Ordering::Relaxed) {
            return;
        }
        let attached = feed.shared.sinks().packets.is_some();
        if attached && feed.shared.keyframes().should_request(Instant::now()) {
            feed.request_keyframe();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize) -> StereoF32 {
        StereoF32 {
            sample_rate: 48_000,
            left: vec![0.5; frames],
            right: vec![0.5; frames],
        }
    }

    struct SoundCounter(Arc<Mutex<usize>>);

    impl crate::output_pipeline::Muxer for SoundCounter {
        type Config = Arc<Mutex<usize>>;

        async fn setup(
            config: Self::Config,
            _: std::path::PathBuf,
            _: Option<VideoInfo>,
            _: Option<AudioInfo>,
            _: Arc<AtomicBool>,
            _: &mut crate::output_pipeline::TaskPool,
        ) -> anyhow::Result<Self> {
            Ok(Self(config))
        }

        fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
            Ok(Ok(()))
        }
    }

    impl crate::output_pipeline::AudioMuxer for SoundCounter {
        fn send_audio_frame(&mut self, frame: AudioFrame, _: Duration) -> anyhow::Result<()> {
            let plane = frame.inner.plane::<f32>(0);
            let sounding = plane.iter().filter(|sample| sample.abs() > 0.25).count();
            *self.0.lock().unwrap() += sounding;
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sound_held_at_stop_reaches_the_track() {
        let timestamps = cap_timestamp::Timestamps::now();
        let (feed, rx) = feed_with_audio_sink();
        let feed = Arc::new(feed);
        let sounding = Arc::new(Mutex::new(0usize));
        let temp = tempfile::tempdir().unwrap();
        let pipeline =
            crate::output_pipeline::OutputPipeline::builder(temp.path().join("phone.ogg"))
                .with_timestamps(timestamps)
                .with_audio_source::<DeviceAudioSource>(DeviceAudioSourceConfig {
                    feed: feed.clone(),
                    rx,
                })
                .build::<SoundCounter>(sounding.clone())
                .await
                .unwrap();
        let base = timestamps
            .instant()
            .checked_sub(Duration::from_secs(1))
            .expect("a second before the take");
        feed_packets(&feed, base, 0, 10, 0.05);
        tokio::time::sleep(Duration::from_millis(400)).await;
        tokio::time::timeout(Duration::from_secs(5), pipeline.stop())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*sounding.lock().unwrap(), 10 * 1024);
    }

    fn run(
        stamps: &mut AudioStamps,
        base: Instant,
        jitter_ms: &[(usize, f64)],
        packets: usize,
    ) -> Vec<f64> {
        let mut out = Vec::new();
        for i in 0..packets {
            let true_s = i as f64 * 1024.0 / 48_000.0;
            let jitter = jitter_ms
                .iter()
                .find(|(at, _)| *at == i)
                .map_or(0.0, |(_, ms)| ms / 1000.0);
            let stamped = base + Duration::from_secs_f64(1.0 + true_s + jitter);
            for (_, at) in stamps.push(tone(1024), stamped) {
                out.push(at.duration_since(base).as_secs_f64() - 1.0);
            }
        }
        out.extend(
            stamps
                .flush()
                .into_iter()
                .map(|(_, at)| at.duration_since(base).as_secs_f64() - 1.0),
        );
        out
    }

    #[test]
    fn device_audio_is_placed_by_its_median_stamp() {
        let base = Instant::now();
        let mut stamps = AudioStamps::new(48_000);
        let out = run(
            &mut stamps,
            base,
            &[(0, -21.3), (1, -21.3), (5, 38.8), (300, 21.3)],
            400,
        );
        assert_eq!(out.len(), 400);
        for (i, at) in out.iter().enumerate() {
            let expected = i as f64 * 1024.0 / 48_000.0;
            assert!(
                (at - expected).abs() < 0.0005,
                "packet {i} at {at} not {expected}"
            );
        }
    }

    #[test]
    fn a_real_break_in_device_audio_moves_the_timeline() {
        let base = Instant::now();
        let mut stamps = AudioStamps::new(48_000);
        let mut out = Vec::new();
        for i in 0..100usize {
            let gap = if i >= 50 { 1.5 } else { 0.0 };
            let stamped = base + Duration::from_secs_f64(1.0 + i as f64 * 1024.0 / 48_000.0 + gap);
            for (_, at) in stamps.push(tone(1024), stamped) {
                out.push(at.duration_since(base).as_secs_f64() - 1.0);
            }
        }
        out.extend(
            stamps
                .flush()
                .into_iter()
                .map(|(_, at)| at.duration_since(base).as_secs_f64() - 1.0),
        );
        assert_eq!(out.len(), 100);
        let expected_51 = 51.0 * 1024.0 / 48_000.0 + 1.5;
        assert!(
            (out[51] - expected_51).abs() < 0.0005,
            "after the break {}",
            out[51]
        );
    }

    fn feed_with_audio_sink() -> (DeviceFeed, mpsc::Receiver<AudioFrame>) {
        let feed = DeviceFeed {
            descriptor: DeviceDescriptor {
                id: "android:held-audio-test".into(),
                platform: DevicePlatform::Android,
                name: "test".into(),
                manufacturer: None,
                model: None,
                product_type: None,
                screen_size: None,
                screen_corner_radius_px: None,
                tablet: false,
                status: cap_device_capture::DeviceStatus::Ready,
            },
            kind: DeviceVideoKind::H264,
            has_audio: true,
            shared: Arc::new(Shared::new()),
            backend: Mutex::new(None),
            threads: Mutex::new(Vec::new()),
        };
        let rx = feed.attach_audio();
        (feed, rx)
    }

    fn feed_packets(feed: &DeviceFeed, base: Instant, from: usize, count: usize, offset_s: f64) {
        for i in from..from + count {
            let stamped =
                base + Duration::from_secs_f64(1.0 + offset_s + i as f64 * 1024.0 / 48_000.0);
            let ready = feed
                .shared
                .audio_stamps
                .lock()
                .unwrap()
                .push(tone(1024), stamped);
            for (audio, at) in ready {
                feed.shared.send_audio(audio, Timestamp::Instant(at));
            }
        }
    }

    fn received(rx: &mut mpsc::Receiver<AudioFrame>) -> usize {
        let mut count = 0;
        while let Ok(Some(_)) = rx.try_next() {
            count += 1;
        }
        count
    }

    #[test]
    fn stopping_right_after_the_start_keeps_the_held_sound() {
        let (feed, mut rx) = feed_with_audio_sink();
        let base = Instant::now();
        feed_packets(&feed, base, 0, 10, 0.0);
        feed.detach_audio();
        assert_eq!(received(&mut rx), 10);
    }

    #[test]
    fn stopping_right_after_a_resume_keeps_the_held_sound() {
        let (feed, mut rx) = feed_with_audio_sink();
        let base = Instant::now();
        feed_packets(&feed, base, 0, 100, 0.0);
        feed_packets(&feed, base, 100, 10, 2.0);
        feed.detach_audio();
        assert_eq!(received(&mut rx), 110);
    }

    #[test]
    fn a_lost_capture_stream_is_reported_until_stop() {
        let id = "android:capture-lost-test";
        let shared = Arc::new(Shared::new());
        register_open(id, &shared);
        assert!(!capture_lost(id));
        shared.disconnected.store(true, Ordering::Release);
        assert!(capture_lost(id));
        assert!(!capture_lost("android:another-device"));
        shared.stopped.store(true, Ordering::Release);
        assert!(!capture_lost(id));
        shared.stopped.store(false, Ordering::Release);
        drop(shared);
        assert!(!capture_lost(id));
    }

    #[test]
    fn keyframe_requests_are_rare() {
        let now = Instant::now();
        let mut state = KeyframeState {
            last_keyframe: Some(now),
            ..Default::default()
        };
        assert!(!state.should_request(now + Duration::from_millis(900)));
        assert!(state.should_request(now + Duration::from_millis(3100)));

        state.wanted_since = Some(now);
        assert!(!state.should_request(now + Duration::from_millis(300)));
        assert!(state.should_request(now + Duration::from_millis(500)));

        state.last_request = Some(now + Duration::from_millis(500));
        assert!(!state.should_request(now + Duration::from_millis(1200)));
        assert!(state.should_request(now + Duration::from_millis(1600)));
    }

    fn packet(keyframe: bool, size: usize) -> EncodedVideoPacket {
        EncodedVideoPacket {
            data: Arc::new(vec![0; size]),
            keyframe,
            timestamp: Timestamp::Instant(Instant::now()),
            tail: false,
        }
    }

    #[test]
    fn gop_replays_from_the_last_keyframe() {
        let mut gop = GopBuffer::default();
        assert!(!gop.push(packet(false, 10)));
        assert!(gop.replay_at(Timestamp::Instant(Instant::now())).is_empty());
        gop.push(packet(true, 10));
        gop.push(packet(false, 10));
        gop.push(packet(true, 10));
        gop.push(packet(false, 10));
        gop.push(packet(false, 10));
        let at = Instant::now();
        let replay = gop.replay_at(Timestamp::Instant(at));
        assert_eq!(replay.len(), 3);
        assert!(replay[0].keyframe && !replay[1].keyframe);
        assert!(
            replay
                .iter()
                .all(|p| matches!(p.timestamp, Timestamp::Instant(t) if t == at))
        );
    }

    #[test]
    fn oversized_gop_is_dropped_and_asks_for_a_keyframe() {
        let mut gop = GopBuffer::default();
        gop.push(packet(true, 10));
        let mut overflowed = false;
        for _ in 0..GOP_MAX_PACKETS + 1 {
            overflowed |= gop.push(packet(false, 10));
        }
        assert!(overflowed);
        assert!(gop.replay_at(Timestamp::Instant(Instant::now())).is_empty());
    }

    #[test]
    fn stereo_frames_keep_both_channels() {
        let audio = StereoF32 {
            sample_rate: 48_000,
            left: vec![0.5, -0.25],
            right: vec![-0.5, 0.25],
        };
        let frame = stereo_frame(&audio);
        assert_eq!(frame.samples(), 2);
        assert_eq!(frame.rate(), 48_000);
        let left: Vec<f32> = frame.data(0)[..8]
            .chunks_exact(4)
            .map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        assert_eq!(left, vec![0.5, -0.25]);
    }
}
