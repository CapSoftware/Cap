use super::start_gate::{AudioAdmission, RecordingStartGate};
use crate::sources::audio_mixer::{AudioMixer, MIXER_STOP_TIMEOUT};
use anyhow::{Context, anyhow};
use cap_media_info::{AudioInfo, VideoInfo};
use cap_timestamp::{MasterClock, SourceClockOutcome, SourceClockState, Timestamp, Timestamps};
use futures::{
    FutureExt, SinkExt, StreamExt, TryFutureExt,
    channel::{mpsc, oneshot},
    future::{BoxFuture, Shared},
    lock::Mutex,
    stream::FuturesUnordered,
};
use std::{
    any::Any,
    future,
    marker::PhantomData,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{self, AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::*;

const CONSECUTIVE_ANOMALY_ERROR_THRESHOLD: u64 = 60;
const LARGE_BACKWARD_JUMP_SECS: f64 = 1.0;
const LARGE_FORWARD_JUMP_SECS: f64 = 2.0;
/// How far a timestamp may lead the pipeline wall clock before a forward jump
/// is treated as a source-clock glitch instead of a real delivery gap. Covers
/// driver timestamp skew and warmup baseline offset.
const FORWARD_JUMP_WALL_TOLERANCE_SECS: f64 = 0.3;

const HEALTH_CHANNEL_CAPACITY: usize = 32;

pub const STALL_BUDGET_MS: u64 = 50;
pub(crate) const STALL_POLL_INTERVAL: Duration = Duration::from_micros(500);

pub const VIDEO_START_GATE_TIMEOUT: Duration = Duration::from_millis(500);
/// How long a primed video track waits after the arm point for a fresh frame
/// before releasing the last pre-arm frame as the recording's first frame.
const STATIC_SOURCE_RELEASE_DELAY: Duration = Duration::from_millis(50);
const STATIC_SOURCE_RELEASE_POLL: Duration = Duration::from_millis(10);

#[cfg(any(windows, all(test, not(target_os = "linux"))))]
type VideoRemap =
    fn(&mut SourceClockState, &MasterClock, Timestamp, u64) -> cap_timestamp::SourceClockRemap;

fn remap_video_timestamp(
    source_clock: &mut SourceClockState,
    master_clock: &MasterClock,
    timestamp: Timestamp,
    frame_duration_ns: u64,
) -> cap_timestamp::SourceClockRemap {
    #[cfg(target_os = "linux")]
    {
        // Nominal cadence snapping accumulates lag for slower continuous sources,
        // then releases it as a >100ms step despite a <50ms source interval.
        source_clock.remap_preserving_cadence(master_clock, timestamp, frame_duration_ns)
    }
    #[cfg(not(target_os = "linux"))]
    {
        source_clock.remap(master_clock, timestamp, frame_duration_ns)
    }
}

pub const AV_START_ALIGNMENT_LIMIT_NS: u64 = 500_000_000;

pub(crate) fn frame_timing_log_threshold_ms(video_config: &VideoInfo) -> u128 {
    let fps = if video_config.frame_rate.0 > 0 && video_config.frame_rate.1 > 0 {
        video_config.frame_rate.0 as f64 / video_config.frame_rate.1 as f64
    } else {
        30.0
    };
    ((1000.0 / fps) * 0.75).round().max(5.0) as u128
}

#[derive(Clone)]
pub struct VideoStartGate {
    inner: Arc<VideoStartGateInner>,
}

struct VideoStartGateInner {
    notify: tokio::sync::Notify,
    start_ns: std::sync::OnceLock<u64>,
}

impl VideoStartGate {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(VideoStartGateInner {
                notify: tokio::sync::Notify::new(),
                start_ns: std::sync::OnceLock::new(),
            }),
        }
    }

    pub fn publish(&self, start_ns: u64) {
        if self.inner.start_ns.set(start_ns).is_ok() {
            self.inner.notify.notify_waiters();
        }
    }

    pub fn is_armed(&self) -> bool {
        self.inner.start_ns.get().is_some()
    }

    pub fn start_ns_if_armed(&self) -> Option<u64> {
        self.inner.start_ns.get().copied()
    }

    pub async fn wait_with_timeout(&self, timeout: Duration) -> Option<u64> {
        if let Some(v) = self.start_ns_if_armed() {
            return Some(v);
        }
        let notified = self.inner.notify.notified();
        tokio::pin!(notified);
        // Register the waiter before re-checking `start_ns` so a concurrent
        // `publish()` cannot race between the check and `notified.await`.
        notified.as_mut().enable();
        if let Some(v) = self.start_ns_if_armed() {
            return Some(v);
        }
        match tokio::time::timeout(timeout, notified).await {
            Ok(()) | Err(_) => self.start_ns_if_armed(),
        }
    }
}

impl Default for VideoStartGate {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn ns_to_sample_count(ns: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    (ns as u128 * sample_rate as u128 / 1_000_000_000u128) as u64
}

pub(crate) enum VideoStartGateAction {
    Passthrough,
    UseFrame(AudioFrame),
    DropFrame,
}

impl std::fmt::Debug for VideoStartGateAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Passthrough => f.write_str("Passthrough"),
            Self::UseFrame(frame) => write!(
                f,
                "UseFrame {{ samples: {}, rate: {} }}",
                frame.inner.samples(),
                frame.inner.rate()
            ),
            Self::DropFrame => f.write_str("DropFrame"),
        }
    }
}

pub(crate) async fn apply_video_start_gate(
    gate: &VideoStartGate,
    frame: &AudioFrame,
    master_clock: &Arc<MasterClock>,
    generator: &mut AudioTimestampGenerator,
    sample_rate: u32,
) -> VideoStartGateAction {
    let video_start_ns = match gate.wait_with_timeout(VIDEO_START_GATE_TIMEOUT).await {
        Some(v) => v,
        None => {
            warn!(
                timeout_ms = VIDEO_START_GATE_TIMEOUT.as_millis() as u64,
                "Video start gate expired before first video frame; \
                 audio will start without encoder-pair gating"
            );
            return VideoStartGateAction::Passthrough;
        }
    };

    let audio_start_ns_i64 = master_clock.remap_raw_ns(frame.timestamp);
    let audio_start_ns = audio_start_ns_i64.max(0) as u64;

    let offset_ns: i128 = video_start_ns as i128 - audio_start_ns as i128;
    let limit = AV_START_ALIGNMENT_LIMIT_NS as i128;
    if offset_ns.abs() > limit {
        warn!(
            video_start_ns,
            audio_start_ns,
            offset_ns = offset_ns as i64,
            limit_ns = AV_START_ALIGNMENT_LIMIT_NS,
            "First-frame A/V offset exceeds alignment limit; skipping trim"
        );
        return VideoStartGateAction::Passthrough;
    }

    if offset_ns == 0 {
        return VideoStartGateAction::Passthrough;
    }

    if offset_ns > 0 {
        let trim_samples = ns_to_sample_count(offset_ns as u64, sample_rate) as usize;
        if trim_samples == 0 {
            return VideoStartGateAction::Passthrough;
        }
        let total_samples = frame.inner.samples();
        if trim_samples >= total_samples {
            return VideoStartGateAction::DropFrame;
        }
        match trim_audio_frame_front(&frame.inner, trim_samples) {
            Some(trimmed) => {
                debug!(
                    trimmed_samples = trim_samples,
                    kept_samples = total_samples - trim_samples,
                    offset_ns = offset_ns as i64,
                    "Trimmed leading audio samples for encoder-pair alignment"
                );
                // Advance the timestamp to the first *committed* sample so that
                // first_timestamp (and therefore mic_start_time in metadata) reflects
                // the actual capture time after the trim, not the pre-trim buffer start.
                // Without this, the editor's mic_offset = display_start - mic_start equals
                // trim_duration and causes it to skip that same duration a second time.
                let trim_duration =
                    Duration::from_nanos(trim_samples as u64 * 1_000_000_000 / sample_rate as u64);
                VideoStartGateAction::UseFrame(AudioFrame::new(
                    trimmed,
                    frame.timestamp + trim_duration,
                ))
            }
            None => {
                warn!(
                    trim_samples,
                    total_samples,
                    "Audio frame trim helper returned None; falling back to passthrough"
                );
                VideoStartGateAction::Passthrough
            }
        }
    } else {
        let silence_ns = (-offset_ns) as u64;
        let silence_samples = ns_to_sample_count(silence_ns, sample_rate);
        if silence_samples == 0 {
            return VideoStartGateAction::Passthrough;
        }
        let advanced = generator.advance_by_duration(Duration::from_nanos(silence_ns));
        debug!(
            silence_ns,
            silence_samples,
            advanced,
            "Advanced audio timeline to match video start (audio arrived after video)"
        );
        VideoStartGateAction::Passthrough
    }
}

pub(crate) fn trim_audio_frame_front(
    frame: &ffmpeg::frame::Audio,
    samples_to_trim: usize,
) -> Option<ffmpeg::frame::Audio> {
    let total = frame.samples();
    if samples_to_trim == 0 {
        return Some(frame.clone());
    }
    if samples_to_trim >= total {
        return None;
    }
    let new_samples = total - samples_to_trim;
    let format = frame.format();
    let channels = frame.channels().max(1) as usize;
    let layout = frame.channel_layout();
    let rate = frame.rate();
    let bytes_per_sample = format.bytes();

    let mut new_frame = ffmpeg::frame::Audio::new(format, new_samples, layout);
    new_frame.set_rate(rate);
    new_frame.set_channel_layout(layout);

    if frame.is_planar() {
        for plane_idx in 0..channels.min(frame.planes()) {
            let src = frame.data(plane_idx);
            let dst = new_frame.data_mut(plane_idx);
            let offset = samples_to_trim * bytes_per_sample;
            let len = new_samples * bytes_per_sample;
            if src.len() < offset + len || dst.len() < len {
                return None;
            }
            dst[..len].copy_from_slice(&src[offset..offset + len]);
        }
    } else {
        let src = frame.data(0);
        let dst = new_frame.data_mut(0);
        let offset = samples_to_trim * bytes_per_sample * channels;
        let len = new_samples * bytes_per_sample * channels;
        if src.len() < offset + len || dst.len() < len {
            return None;
        }
        dst[..len].copy_from_slice(&src[offset..offset + len]);
    }

    Some(new_frame)
}

#[cfg(any(test, target_os = "macos", windows))]
pub(crate) enum BlockingThreadFinish {
    Clean,
    Failed(anyhow::Error),
    TimedOut(anyhow::Error),
}

#[derive(Debug, thiserror::Error)]
#[error("out-of-process media finalization failed after the encoder joined: {source:#}")]
pub(crate) struct OopMediaFailureAfterJoin {
    #[source]
    source: anyhow::Error,
}

impl OopMediaFailureAfterJoin {
    #[cfg(any(test, target_os = "macos", windows))]
    pub(crate) fn new(source: anyhow::Error) -> Self {
        Self { source }
    }
}

#[cfg(any(test, target_os = "macos", windows))]
pub(crate) fn resolve_oop_thread_finish(
    thread_result: BlockingThreadFinish,
) -> anyhow::Result<anyhow::Result<()>> {
    match thread_result {
        BlockingThreadFinish::Clean => Ok(Ok(())),
        BlockingThreadFinish::Failed(error)
            if error.chain().any(|cause| {
                cause
                    .downcast_ref::<super::oop_muxer::MuxerSubprocessFinishError>()
                    .is_some_and(super::oop_muxer::MuxerSubprocessFinishError::child_reaped)
            }) =>
        {
            Ok(Err(anyhow::Error::new(OopMediaFailureAfterJoin::new(
                error,
            ))))
        }
        BlockingThreadFinish::Failed(error) | BlockingThreadFinish::TimedOut(error) => Err(error),
    }
}

#[cfg(any(test, target_os = "macos", windows))]
fn join_blocking_thread(
    handle: std::thread::JoinHandle<anyhow::Result<()>>,
    label: &str,
) -> anyhow::Result<()> {
    match handle.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            let message = format!("{label} returned error: {error:#}");
            Err(error.context(message))
        }
        Err(panic_payload) => Err(anyhow!("{label} panicked during finish: {panic_payload:?}")),
    }
}

#[cfg(any(test, target_os = "macos", windows))]
pub(crate) fn spawn_blocking_thread_timeout_cleanup(
    handle: std::thread::JoinHandle<anyhow::Result<()>>,
    label: &str,
) -> std::sync::mpsc::Receiver<anyhow::Result<()>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let label = label.to_string();
    std::thread::spawn(move || {
        let result = join_blocking_thread(handle, &label);
        match &result {
            Ok(()) => warn!(worker = %label, "Timed-out blocking worker later exited cleanly"),
            Err(error) => error!(
                worker = %label,
                error = %error,
                "Timed-out blocking worker later exited with failure"
            ),
        }
        let _ = tx.send(result);
    });
    rx
}

#[derive(Debug, Clone)]
pub enum PipelineHealthEvent {
    FrameDropRateHigh {
        source: String,
        rate_pct: f64,
    },
    AudioGapDetected {
        gap_ms: u64,
    },
    AudioDegradedToVideoOnly {
        reason: String,
    },
    SourceRestarting,
    SourceRestarted,
    Stalled {
        source: String,
        waited_ms: u64,
    },
    MuxerCrashed {
        reason: String,
    },
    DiskSpaceLow {
        bytes_remaining: u64,
        warn_threshold_bytes: u64,
    },
    DiskSpaceExhausted {
        bytes_remaining: u64,
    },
    DeviceLost {
        subsystem: String,
    },
    EncoderRebuilt {
        backend: String,
        attempt: u32,
    },
    SourceAudioReset {
        source: String,
        starvation_ms: u64,
    },
    MicrophoneDigitalSilence,
    RecoveryFragmentCorrupt {
        path: String,
        reason: String,
    },
    CaptureTargetLost {
        target: String,
    },
    EncoderTailLost {
        encoder: String,
    },
    FramesLost {
        source: String,
        displayed: u64,
        lost_in_capture: u64,
        lost_before_encoder: u64,
        lost_in_encoder: u64,
    },
}

pub type HealthSender = tokio::sync::mpsc::Sender<PipelineHealthEvent>;
pub type HealthReceiver = tokio::sync::mpsc::Receiver<PipelineHealthEvent>;

fn new_health_channel() -> (HealthSender, HealthReceiver) {
    tokio::sync::mpsc::channel(HEALTH_CHANNEL_CAPACITY)
}

pub fn emit_health(tx: &HealthSender, event: PipelineHealthEvent) {
    use cap_utils::operation_diagnostics::{Field, health_event};
    match &event {
        PipelineHealthEvent::FrameDropRateHigh { rate_pct, .. } => health_event(
            0,
            "high_frame_drop_rate",
            &[Field::number(
                "drop_rate_basis_points",
                (rate_pct * 100.0).max(0.0) as u64,
            )],
        ),
        PipelineHealthEvent::AudioGapDetected { gap_ms } => {
            health_event(1, "audio_gap", &[Field::number("gap_ms", *gap_ms)])
        }
        PipelineHealthEvent::AudioDegradedToVideoOnly { .. } => {
            health_event(2, "audio_degraded_to_video_only", &[])
        }
        PipelineHealthEvent::SourceRestarting => health_event(3, "source_restarting", &[]),
        PipelineHealthEvent::SourceRestarted => health_event(4, "source_restarted", &[]),
        PipelineHealthEvent::Stalled { waited_ms, .. } => health_event(
            5,
            "pipeline_stalled",
            &[Field::number("waited_ms", *waited_ms)],
        ),
        PipelineHealthEvent::MuxerCrashed { .. } => health_event(6, "muxer_crashed", &[]),
        PipelineHealthEvent::DiskSpaceLow {
            bytes_remaining, ..
        } => health_event(
            7,
            "disk_space_low",
            &[Field::number("bytes_remaining", *bytes_remaining)],
        ),
        PipelineHealthEvent::DiskSpaceExhausted { bytes_remaining } => health_event(
            8,
            "disk_space_exhausted",
            &[Field::number("bytes_remaining", *bytes_remaining)],
        ),
        PipelineHealthEvent::DeviceLost { .. } => health_event(9, "device_lost", &[]),
        PipelineHealthEvent::EncoderRebuilt { attempt, .. } => health_event(
            10,
            "encoder_rebuilt",
            &[Field::number("attempt", *attempt as u64)],
        ),
        PipelineHealthEvent::SourceAudioReset { starvation_ms, .. } => health_event(
            11,
            "source_audio_reset",
            &[Field::number("starvation_ms", *starvation_ms)],
        ),
        PipelineHealthEvent::RecoveryFragmentCorrupt { .. } => {
            health_event(12, "recovery_fragment_corrupt", &[])
        }
        PipelineHealthEvent::CaptureTargetLost { .. } => {
            health_event(13, "capture_target_lost", &[])
        }
        PipelineHealthEvent::MicrophoneDigitalSilence => {
            health_event(14, "microphone_digital_silence", &[])
        }
        PipelineHealthEvent::EncoderTailLost { .. } => health_event(15, "encoder_tail_lost", &[]),
        PipelineHealthEvent::FramesLost {
            displayed,
            lost_in_capture,
            lost_before_encoder,
            lost_in_encoder,
            ..
        } => health_event(
            16,
            "frames_lost",
            &[
                Field::number("displayed", *displayed),
                Field::number("lost_in_capture", *lost_in_capture),
                Field::number("lost_before_encoder", *lost_before_encoder),
                Field::number("lost_in_encoder", *lost_in_encoder),
            ],
        ),
    }
    let _ = tx.try_send(event);
}

#[derive(Clone, Default)]
pub struct SharedHealthSender {
    inner: Arc<std::sync::RwLock<Option<HealthSender>>>,
}

impl SharedHealthSender {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    pub fn set(&self, tx: HealthSender) {
        if let Ok(mut guard) = self.inner.write() {
            *guard = Some(tx);
        }
    }

    pub fn get(&self) -> Option<HealthSender> {
        self.inner.read().ok().and_then(|guard| guard.clone())
    }

    pub fn emit(&self, event: PipelineHealthEvent) {
        if let Some(tx) = self.get() {
            emit_health(&tx, event);
        }
    }
}

/// Reports the frames an encoder lost while it finished.
#[cfg(any(target_os = "macos", windows))]
pub(super) fn report_lost_at_stop(
    health_tx: &SharedHealthSender,
    source: &str,
    written: u64,
    lost: u64,
) {
    if lost == 0 {
        return;
    }
    warn!(source, written, lost, "Frames were lost at the stop");
    health_tx.emit(PipelineHealthEvent::FramesLost {
        source: source.to_string(),
        displayed: written + lost,
        lost_in_capture: 0,
        lost_before_encoder: 0,
        lost_in_encoder: lost,
    });
}

#[cfg(all(test, any(target_os = "macos", windows)))]
#[test]
fn frames_lost_at_the_stop_are_reported_once() {
    let (tx, mut rx) = new_health_channel();
    let health_tx = SharedHealthSender::new();
    health_tx.set(tx);
    report_lost_at_stop(&health_tx, "screen", 100, 0);
    assert!(rx.try_recv().is_err());
    report_lost_at_stop(&health_tx, "screen", 97, 3);
    assert!(matches!(
        rx.try_recv(),
        Ok(PipelineHealthEvent::FramesLost {
            displayed: 100,
            lost_in_encoder: 3,
            ..
        })
    ));
    assert!(rx.try_recv().is_err());
}

pub const DISK_SPACE_POLL_INTERVAL: Duration = Duration::from_secs(2);

pub struct DiskSpaceMonitor {
    last_poll: Option<Instant>,
    last_status: cap_utils::disk_space::DiskSpaceStatus,
    stopped: bool,
    #[cfg(windows)]
    query: Option<cap_enc_ffmpeg::StorageCall>,
}

impl DiskSpaceMonitor {
    pub fn new() -> Self {
        Self {
            last_poll: None,
            last_status: cap_utils::disk_space::DiskSpaceStatus::Ok,
            stopped: false,
            #[cfg(windows)]
            query: None,
        }
    }

    /// Raises `call` while a free-space query has not returned: a volume slow
    /// to answer holds the thread that polls as a slow write would.
    #[cfg(windows)]
    pub fn report_query_to(&mut self, call: cap_enc_ffmpeg::StorageCall) {
        self.query = Some(call);
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub fn poll(&mut self, path: &Path, health: &SharedHealthSender) -> DiskSpacePollResult {
        if self.stopped {
            return DiskSpacePollResult::Stopped;
        }

        let now = Instant::now();
        if let Some(last) = self.last_poll
            && now.duration_since(last) < DISK_SPACE_POLL_INTERVAL
        {
            return DiskSpacePollResult::Skipped;
        }
        self.last_poll = Some(now);

        #[cfg(windows)]
        if let Some(query) = &self.query {
            query.set(true);
        }
        let bytes = cap_utils::disk_space::free_bytes_for_path(path);
        #[cfg(windows)]
        if let Some(query) = &self.query {
            query.set(false);
        }
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(err) => {
                trace!(error = %err, path = %path.display(), "DiskSpaceMonitor: free_bytes_for_path failed");
                return DiskSpacePollResult::Ok;
            }
        };

        let status = cap_utils::disk_space::DiskSpaceStatus::from_bytes(bytes);
        let changed = status != self.last_status;
        self.last_status = status;

        match status {
            cap_utils::disk_space::DiskSpaceStatus::Ok => DiskSpacePollResult::Ok,
            cap_utils::disk_space::DiskSpaceStatus::Low => {
                if changed {
                    warn!(
                        bytes_remaining = bytes,
                        warn_threshold_bytes = cap_utils::disk_space::LOW_DISK_WARN_BYTES,
                        path = %path.display(),
                        "Disk space low"
                    );
                    health.emit(PipelineHealthEvent::DiskSpaceLow {
                        bytes_remaining: bytes,
                        warn_threshold_bytes: cap_utils::disk_space::LOW_DISK_WARN_BYTES,
                    });
                }
                DiskSpacePollResult::Low {
                    bytes_remaining: bytes,
                }
            }
            cap_utils::disk_space::DiskSpaceStatus::Exhausted => {
                if changed {
                    error!(
                        bytes_remaining = bytes,
                        path = %path.display(),
                        "Disk space exhausted; stopping recording"
                    );
                    health.emit(PipelineHealthEvent::DiskSpaceExhausted {
                        bytes_remaining: bytes,
                    });
                }
                self.stopped = true;
                DiskSpacePollResult::Exhausted {
                    bytes_remaining: bytes,
                }
            }
        }
    }
}

impl Default for DiskSpaceMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskSpacePollResult {
    Skipped,
    Ok,
    Low { bytes_remaining: u64 },
    Exhausted { bytes_remaining: u64 },
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallSendOutcome {
    Sent,
    StalledAndDropped { waited_ms: u64 },
    Disconnected,
}

pub(crate) fn send_with_stall_budget_futures<T>(
    tx: &mut mpsc::Sender<T>,
    frame: T,
    source: &'static str,
    health_tx: &HealthSender,
) -> StallSendOutcome {
    let start = Instant::now();
    let budget = Duration::from_millis(STALL_BUDGET_MS);
    let mut frame = Some(frame);
    loop {
        let payload = frame.take().expect("frame retained across loop iterations");
        match tx.try_send(payload) {
            Ok(()) => return StallSendOutcome::Sent,
            Err(err) if err.is_full() => {
                let elapsed = start.elapsed();
                if elapsed >= budget {
                    let waited_ms = elapsed.as_millis() as u64;
                    emit_health(
                        health_tx,
                        PipelineHealthEvent::Stalled {
                            source: source.to_string(),
                            waited_ms,
                        },
                    );
                    return StallSendOutcome::StalledAndDropped { waited_ms };
                }
                frame = Some(err.into_inner());
                std::thread::sleep(STALL_POLL_INTERVAL);
            }
            Err(_) => return StallSendOutcome::Disconnected,
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn send_with_stall_budget_flume<T>(
    tx: &flume::Sender<T>,
    frame: T,
    source: &'static str,
    health_tx: &HealthSender,
) -> StallSendOutcome {
    send_with_stall_budget_flume_for(
        tx,
        frame,
        source,
        health_tx,
        Duration::from_millis(STALL_BUDGET_MS),
    )
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn send_with_stall_budget_flume_for<T>(
    tx: &flume::Sender<T>,
    frame: T,
    source: &'static str,
    health_tx: &HealthSender,
    budget: Duration,
) -> StallSendOutcome {
    let start = Instant::now();
    let deadline = start + budget;
    match tx.send_deadline(frame, deadline) {
        Ok(()) => StallSendOutcome::Sent,
        Err(flume::SendTimeoutError::Timeout(_)) => {
            let waited_ms = start.elapsed().as_millis() as u64;
            emit_health(
                health_tx,
                PipelineHealthEvent::Stalled {
                    source: source.to_string(),
                    waited_ms,
                },
            );
            StallSendOutcome::StalledAndDropped { waited_ms }
        }
        Err(flume::SendTimeoutError::Disconnected(_)) => StallSendOutcome::Disconnected,
    }
}

/// An encoder or writer thread that did not finish in time and may still be
/// running.
#[cfg(any(test, target_os = "macos", windows))]
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct BlockingThreadStillRunning(String);

#[cfg(any(test, target_os = "macos", windows))]
pub(crate) fn wait_for_blocking_thread_finish(
    handle: std::thread::JoinHandle<anyhow::Result<()>>,
    timeout: Duration,
    label: &str,
) -> BlockingThreadFinish {
    let start = Instant::now();

    loop {
        if handle.is_finished() {
            return match join_blocking_thread(handle, label) {
                Ok(()) => BlockingThreadFinish::Clean,
                Err(error) => BlockingThreadFinish::Failed(error),
            };
        }

        if start.elapsed() > timeout {
            drop(spawn_blocking_thread_timeout_cleanup(handle, label));
            return BlockingThreadFinish::TimedOut(anyhow::Error::new(BlockingThreadStillRunning(
                format!("{label} did not finish within {timeout:?}"),
            )));
        }

        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn combine_finish_errors(
    primary: anyhow::Error,
    secondary: anyhow::Error,
) -> anyhow::Error {
    anyhow!("{primary:#}; {secondary:#}")
}

fn video_mux_send_error(frame_count: u64, error: anyhow::Error) -> anyhow::Error {
    anyhow!("Video muxer stopped accepting frames at frame {frame_count}: {error}")
}

/// Keeps the whole cause chain: a bare context such as "connect PipeWire
/// stream to portal node" says nothing about why.
fn task_failure(name: &str, error: &anyhow::Error) -> anyhow::Error {
    anyhow!("Task {name} failed: {error:#}")
}

pub(crate) struct AudioTimestampGenerator {
    sample_rate: u32,
    total_samples: u64,
    clock_samples_advanced: u64,
    master_clock: Option<Arc<MasterClock>>,
}

const VIDEO_WALL_CLOCK_TOLERANCE_SECS: f64 = 0.1;
const ANCHOR_DEFERRAL_LIMIT_SECS: f64 = 3.0;
#[cfg(not(target_os = "linux"))]
const STALE_CAPTURE_SECS: f64 = 1.0;
// A capture-time step this long since the previous frame means the source went
// quiet (a static screen, dropped frames).
#[cfg(not(target_os = "linux"))]
const SOURCE_GAP: Duration = Duration::from_millis(100);
// After such a gap, a capture time this much older than the frame's hand-off
// is not trusted.
#[cfg(not(target_os = "linux"))]
const STALE_AFTER_GAP_NS: i128 = 50_000_000;

#[cfg(not(target_os = "linux"))]
fn timely_screen_callback(age: Duration) -> bool {
    age.as_nanos() <= STALE_AFTER_GAP_NS as u128
}

impl AudioTimestampGenerator {
    #[cfg(test)]
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            total_samples: 0,
            clock_samples_advanced: 0,
            master_clock: None,
        }
    }

    #[cfg(test)]
    fn from_master_clock(master_clock: Arc<MasterClock>) -> Self {
        let rate = master_clock.sample_rate();
        Self::from_master_clock_with_rate(master_clock, rate)
    }

    /// The generator converts counted samples into time, so it must run at
    /// the audio source's real sample rate. The shared master clock may run
    /// at a different (default 48kHz) rate: counting a 44.1kHz mic's samples
    /// against a 48kHz clock makes the audio timeline lag real time and the
    /// gap tracker "corrects" the difference with bogus silence — the
    /// recording then plays at the wrong speed.
    fn from_master_clock_with_rate(master_clock: Arc<MasterClock>, sample_rate: u32) -> Self {
        Self {
            sample_rate: if sample_rate > 0 {
                sample_rate
            } else {
                master_clock.sample_rate()
            },
            total_samples: 0,
            clock_samples_advanced: 0,
            master_clock: Some(master_clock),
        }
    }

    fn advance_clock(&mut self) {
        let Some(clock) = &self.master_clock else {
            return;
        };
        // Convert source-rate samples into clock-rate samples so the shared
        // clock advances by real time regardless of the source's rate. The
        // conversion runs on the cumulative total: converting each buffer
        // independently truncates up to one clock sample per call, which
        // accumulates into real drift for non-integer ratios (44.1k -> 48k).
        let target = if clock.sample_rate() == self.sample_rate {
            self.total_samples
        } else {
            (self.total_samples as u128 * clock.sample_rate() as u128
                / u128::from(self.sample_rate.max(1))) as u64
        };
        let delta = target.saturating_sub(self.clock_samples_advanced);
        self.clock_samples_advanced = target;
        if delta > 0 {
            clock.advance_samples(delta);
        }
    }

    fn next_timestamp(&mut self, frame_samples: u64) -> Duration {
        let timestamp_nanos = samples_to_nanos(self.total_samples, self.sample_rate);
        self.total_samples += frame_samples;
        self.advance_clock();
        Duration::from_nanos(timestamp_nanos)
    }

    fn advance_by_duration(&mut self, duration: Duration) -> u64 {
        let samples = (duration.as_secs_f64() * self.sample_rate as f64).round() as u64;
        self.total_samples += samples;
        self.advance_clock();
        samples
    }
}

fn samples_to_nanos(samples: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    let nanos = (samples as u128 * 1_000_000_000u128) / sample_rate as u128;
    if nanos > u64::MAX as u128 {
        u64::MAX
    } else {
        nanos as u64
    }
}

const WIRED_GAP_THRESHOLD: Duration = Duration::from_millis(70);
const WIRELESS_GAP_THRESHOLD: Duration = Duration::from_millis(160);
const AUDIO_WALL_CLOCK_TOLERANCE: Duration = Duration::from_millis(100);
const AUDIO_OVERLAP_TOLERANCE: Duration = Duration::from_millis(5);
const LONG_SILENCE_LOG_THRESHOLD: Duration = Duration::from_secs(1);
/// Cap on individual synthesized-silence frames; long fills are emitted as a
/// sequence of frames so a multi-second dead zone doesn't allocate one giant
/// buffer.
const SILENCE_FRAME_MAX: Duration = Duration::from_secs(1);

/// How much trailing silence the track needs to reach the stop point.
/// `track_target_elapsed` must be in the track's own timeline (epoch-relative
/// target minus the track's start offset); both the previous overshoot
/// (mic tracks padded past the stop point) and the previous shortfall
/// (a system-audio track whose last sound came long before stop stayed
/// short) came from comparing an epoch-relative target against the
/// track-local timeline.
fn audio_tail_padding_duration(
    audio_elapsed: Duration,
    track_target_elapsed: Duration,
) -> Duration {
    track_target_elapsed.saturating_sub(audio_elapsed)
}

const STARTUP_OVERLAP_DROP_FRAME_COUNT: u64 = 3;

/// Overlap-trim accounting surfaced from the audio mux task at finish so the editor can
/// compensate for stale-startup drift from typed metadata rather than the recording log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioGapSummary {
    pub total_overlap_trimmed_ms: u32,
    pub startup_overlap_trimmed_ms: u32,
    pub overlap_dropped_frames: u32,
    pub startup_overlap_drops: u32,
}

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct InstantScreenOrigin {
    remapped: OnceLock<Duration>,
    converted: OnceLock<Duration>,
    ready: tokio::sync::Notify,
}

#[cfg(any(windows, target_os = "macos", test))]
struct ScreenTiming {
    audio_origin: Option<Arc<InstantScreenOrigin>>,
}

#[cfg(any(windows, target_os = "macos", test))]
tokio::task_local! {
    static SCREEN_TIMING: ScreenTiming;
}

#[cfg(any(windows, all(test, not(target_os = "linux"))))]
pub(crate) fn with_studio_screen_clock<F: Future>(pipeline: F) -> impl Future<Output = F::Output> {
    // An async wrapper would retain the large WGC setup future inline in every
    // enclosing startup future and overflow the Windows caller's stack.
    SCREEN_TIMING.scope(ScreenTiming { audio_origin: None }, Box::pin(pipeline))
}

#[cfg(any(windows, all(test, not(target_os = "linux"))))]
fn video_clock() -> VideoRemap {
    // WGC timestamps identify real display updates. Snapping a sparse
    // update to a nominal slot can anchor the rest of the video early.
    if SCREEN_TIMING.try_with(|_| ()).is_ok() {
        SourceClockState::remap_screen
    } else {
        remap_video_timestamp
    }
}

#[cfg(any(windows, target_os = "macos", test))]
impl InstantScreenOrigin {
    pub(crate) async fn scope<F: Future>(has_start_gate: bool, future: F) -> F::Output {
        let timing = ScreenTiming {
            audio_origin: (!has_start_gate).then(Arc::default),
        };
        SCREEN_TIMING.scope(timing, future).await
    }

    pub(crate) fn current() -> Option<Arc<Self>> {
        SCREEN_TIMING
            .try_with(|timing| timing.audio_origin.clone())
            .ok()
            .flatten()
    }

    pub(crate) fn converted(&self, timestamp: Duration) {
        if self.converted.set(timestamp).is_ok() {
            self.ready.notify_one();
        }
    }

    async fn wait_for_conversion(&self) {
        if self.converted.get().is_none() {
            let _ = tokio::time::timeout(Duration::from_millis(50), self.ready.notified()).await;
        }
    }

    fn audio_epoch(
        &self,
        start: Timestamps,
        frame: Timestamp,
        paused: Duration,
        observed: Instant,
    ) -> Option<Timestamps> {
        let offset = self.remapped.get()?.checked_add(*self.converted.get()?)?;
        let capture = frame.checked_duration_since(start)?;
        if capture > observed.saturating_duration_since(start.instant()) {
            return None;
        }
        // Never trim speech when conversion lags the microphone. Bound the
        // synchronous silence fill so a late device cannot stall live input.
        let head = capture.checked_sub(offset)?.saturating_sub(paused);
        (head <= SILENCE_FRAME_MAX * 2).then(|| start + offset)
    }
}

struct AudioGapTracker {
    #[cfg(any(windows, target_os = "macos", test))]
    instant_origin: Option<Arc<InstantScreenOrigin>>,
    first_frame_ts: Option<Timestamp>,
    first_frame_wall_clock: Option<Instant>,
    /// How long after its capture time the first frame reached the mux task.
    /// Overlap detection adds it back to the wall-clock bound so the bound is
    /// measured from the first frame's capture, not from its delivery.
    first_frame_delivery_lag: Duration,
    reference: Timestamps,
    gap_threshold: Duration,
    total_silence_inserted: Duration,
    silence_insertion_count: u64,
    last_silence_log: Option<Instant>,
    overlap_event_count: u64,
    overlap_dropped_frames: u64,
    startup_overlap_drops: u64,
    total_overlap_trimmed: Duration,
    startup_overlap_trimmed: Duration,
}

impl AudioGapTracker {
    fn new(has_wireless_source: bool, reference: Timestamps) -> Self {
        Self {
            #[cfg(any(windows, target_os = "macos", test))]
            instant_origin: None,
            first_frame_ts: None,
            first_frame_wall_clock: None,
            first_frame_delivery_lag: Duration::ZERO,
            reference,
            gap_threshold: if has_wireless_source {
                WIRELESS_GAP_THRESHOLD
            } else {
                WIRED_GAP_THRESHOLD
            },
            total_silence_inserted: Duration::ZERO,
            silence_insertion_count: 0,
            last_silence_log: None,
            overlap_event_count: 0,
            overlap_dropped_frames: 0,
            startup_overlap_drops: 0,
            total_overlap_trimmed: Duration::ZERO,
            startup_overlap_trimmed: Duration::ZERO,
        }
    }

    fn record_overlap(&mut self, overlap: Duration, dropped_whole_frame: bool, frame_count: u64) {
        self.overlap_event_count += 1;
        self.total_overlap_trimmed = self.total_overlap_trimmed.saturating_add(overlap);
        let is_startup_overlap = frame_count < STARTUP_OVERLAP_DROP_FRAME_COUNT;
        if is_startup_overlap {
            self.startup_overlap_trimmed = self.startup_overlap_trimmed.saturating_add(overlap);
        }
        if dropped_whole_frame {
            self.overlap_dropped_frames += 1;
            if is_startup_overlap {
                self.startup_overlap_drops += 1;
            }
        }
    }

    fn gap_summary(&self) -> AudioGapSummary {
        AudioGapSummary {
            total_overlap_trimmed_ms: u32::try_from(self.total_overlap_trimmed.as_millis())
                .unwrap_or(u32::MAX),
            startup_overlap_trimmed_ms: u32::try_from(self.startup_overlap_trimmed.as_millis())
                .unwrap_or(u32::MAX),
            overlap_dropped_frames: u32::try_from(self.overlap_dropped_frames).unwrap_or(u32::MAX),
            startup_overlap_drops: u32::try_from(self.startup_overlap_drops).unwrap_or(u32::MAX),
        }
    }

    fn mark_started(&mut self, frame_ts: Timestamp, wall_clock: Instant) {
        if self.first_frame_ts.is_none() {
            self.first_frame_ts = Some(frame_ts);
            self.first_frame_wall_clock = Some(wall_clock);
            let lag_secs = Timestamp::Instant(wall_clock)
                .signed_duration_since_secs(self.reference)
                - frame_ts.signed_duration_since_secs(self.reference);
            self.first_frame_delivery_lag = if lag_secs.is_finite() && lag_secs > 0.0 {
                Duration::from_secs_f64(lag_secs)
            } else {
                Duration::ZERO
            };
        }
    }

    fn started(&self) -> bool {
        self.first_frame_ts.is_some()
    }

    /// Offset of this track's timeline zero from the pipeline epoch: the
    /// capture time of the first muxed frame, or zero when the track is
    /// anchored at the epoch itself.
    fn track_start_offset(&self) -> Option<Duration> {
        let secs = self
            .first_frame_ts?
            .signed_duration_since_secs(self.reference);
        Some(Duration::from_secs_f64(secs.max(0.0)))
    }

    /// Capture time elapsed since the first frame, pause excised, bounded by
    /// the wall clock elapsed since the first frame was delivered (plus
    /// `AUDIO_WALL_CLOCK_TOLERANCE`) so a spurious forward timestamp jump can't
    /// request more silence than real time has passed.
    fn capture_elapsed(
        &self,
        current_frame_ts: Timestamp,
        total_pause_duration: Duration,
        wall_clock: Instant,
    ) -> Option<Duration> {
        self.bounded_capture_elapsed(
            current_frame_ts,
            total_pause_duration,
            wall_clock,
            Duration::ZERO,
        )
    }

    fn bounded_capture_elapsed(
        &self,
        current_frame_ts: Timestamp,
        total_pause_duration: Duration,
        wall_clock: Instant,
        wall_clock_allowance: Duration,
    ) -> Option<Duration> {
        let first_ts = self.first_frame_ts?;
        let first_wall_clock = self.first_frame_wall_clock?;
        let delta_secs = current_frame_ts.signed_duration_since_secs(self.reference)
            - first_ts.signed_duration_since_secs(self.reference);
        if !delta_secs.is_finite() || delta_secs <= 0.0 {
            return Some(Duration::ZERO);
        }
        let capture_elapsed =
            Duration::from_secs_f64(delta_secs).saturating_sub(total_pause_duration);
        let wall_clock_elapsed = wall_clock
            .saturating_duration_since(first_wall_clock)
            .saturating_sub(total_pause_duration)
            .saturating_add(AUDIO_WALL_CLOCK_TOLERANCE)
            .saturating_add(wall_clock_allowance);

        Some(capture_elapsed.min(wall_clock_elapsed))
    }

    fn detect_gap(
        &self,
        current_frame_ts: Timestamp,
        sample_based_elapsed: Duration,
        total_pause_duration: Duration,
        wall_clock: Instant,
    ) -> Option<Duration> {
        let capture_elapsed =
            self.capture_elapsed(current_frame_ts, total_pause_duration, wall_clock)?;

        if capture_elapsed <= sample_based_elapsed {
            return None;
        }

        let gap = capture_elapsed.saturating_sub(sample_based_elapsed);
        if gap > self.gap_threshold {
            // The full gap is inserted: capture_elapsed is already clamped to
            // wall-clock elapsed (+tolerance), so a large value here is a real
            // silent stretch (e.g. WASAPI loopback delivers nothing while the
            // system plays no sound), not a bogus timestamp. Truncating it
            // (the old 1s cap) placed the audio that follows a long dead zone
            // up to the truncated amount too early until repeated insertions
            // converged, smearing the first seconds after the gap.
            Some(gap)
        } else {
            None
        }
    }

    /// Samples committed past the frame's capture time. The capture time is
    /// bounded by the wall clock measured from the first frame's CAPTURE
    /// (delivery instant minus its delivery lag), i.e. a frame may be stamped
    /// at most `AUDIO_WALL_CLOCK_TOLERANCE` after the instant it is observed.
    /// Measuring from the first frame's delivery instead would read any later
    /// drop in delivery latency (a slow first receive, a startup backlog that
    /// drains) as overlap and delete real samples. The bound still trims
    /// sample-stamped mixer output whose device clock runs fast.
    fn detect_overlap(
        &self,
        current_frame_ts: Timestamp,
        sample_based_elapsed: Duration,
        total_pause_duration: Duration,
        wall_clock: Instant,
    ) -> Option<Duration> {
        let capture_elapsed = self.bounded_capture_elapsed(
            current_frame_ts,
            total_pause_duration,
            wall_clock,
            self.first_frame_delivery_lag,
        )?;

        if sample_based_elapsed <= capture_elapsed.saturating_add(AUDIO_OVERLAP_TOLERANCE) {
            return None;
        }

        Some(sample_based_elapsed.saturating_sub(capture_elapsed))
    }

    fn record_insertion(&mut self, duration: Duration) {
        self.silence_insertion_count += 1;
        self.total_silence_inserted += duration;

        let should_log = self
            .last_silence_log
            .map(|t| t.elapsed() >= Duration::from_secs(5))
            .unwrap_or(true);

        if should_log {
            warn!(
                gap_ms = duration.as_millis(),
                total_silence_ms = self.total_silence_inserted.as_millis(),
                insertion_count = self.silence_insertion_count,
                threshold_ms = self.gap_threshold.as_millis(),
                "Audio gap detected, inserting silence"
            );
            self.last_silence_log = Some(Instant::now());
        }
    }
}

/// Send `total_samples` of synthesized silence starting at the track-local
/// sample position `start_samples`, split into frames of at most
/// [`SILENCE_FRAME_MAX`]. Each frame's mux timestamp is derived from the
/// running sample count so long fills stay sample-accurate.
async fn send_silence_frames<TMuxer: AudioMuxer>(
    muxer: &Arc<Mutex<TMuxer>>,
    audio_info: &AudioInfo,
    frame_ts: Timestamp,
    start_samples: u64,
    total_samples: u64,
) -> anyhow::Result<()> {
    let sample_rate = audio_info.sample_rate;
    let chunk_max = ((sample_rate.max(1) as u64) * SILENCE_FRAME_MAX.as_millis() as u64) / 1000;
    let chunk_max = chunk_max.max(1);
    let mut sent = 0u64;
    while sent < total_samples {
        let n = (total_samples - sent).min(chunk_max);
        let elapsed = Duration::from_nanos(samples_to_nanos(start_samples + sent, sample_rate));
        let silence = create_silence_frame(audio_info, n as usize);
        muxer
            .lock()
            .await
            .send_audio_frame(AudioFrame::new(silence, frame_ts), elapsed)?;
        sent += n;
    }
    Ok(())
}

fn create_silence_frame(audio_info: &AudioInfo, sample_count: usize) -> ffmpeg::frame::Audio {
    let mut frame = ffmpeg::frame::Audio::new(
        audio_info.sample_format,
        sample_count,
        audio_info.channel_layout(),
    );

    for i in 0..frame.planes() {
        frame.data_mut(i).fill(0);
    }

    frame.set_rate(audio_info.sample_rate);
    frame
}

fn duration_to_sample_count(duration: Duration, sample_rate: u32) -> u64 {
    let ns = duration.as_nanos().min(u64::MAX as u128) as u64;
    ns_to_sample_count(ns, sample_rate)
}

#[derive(Default)]
struct CaptureInstantTimeline {
    source_epoch: Duration,
    output_epoch: Duration,
    last_output: Duration,
    last_wall: Option<Duration>,
}

impl CaptureInstantTimeline {
    // Continues an existing output timeline from `output_epoch`, which the
    // frame captured at `source` was stamped with, so later frames advance by
    // their capture-time delta.
    #[cfg(not(target_os = "linux"))]
    fn continuing(
        source: Duration,
        output_epoch: Duration,
        output: Duration,
        wall: Duration,
    ) -> Self {
        Self {
            source_epoch: source,
            output_epoch,
            last_output: output,
            last_wall: Some(wall),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn candidate(&self, source: Duration) -> Duration {
        self.output_epoch
            .saturating_add(source.saturating_sub(self.source_epoch))
    }

    // Stamps one frame with `output` (kept monotonic and under the wall-clock
    // bound) without moving the epoch, so later frames keep their capture
    // cadence.
    #[cfg(not(target_os = "linux"))]
    fn place(&mut self, output: Duration, wall: Duration) -> Duration {
        let bound = wall.saturating_add(Duration::from_secs_f64(VIDEO_WALL_CLOCK_TOLERANCE_SECS));
        let output = output.clamp(self.last_output, bound.max(self.last_output));
        self.last_output = output;
        self.last_wall = Some(wall);
        output
    }

    fn calculate(
        &mut self,
        source: Duration,
        wall: Duration,
        discontinuity: bool,
    ) -> (Duration, bool) {
        if discontinuity {
            self.source_epoch = source;
            self.output_epoch = self.last_output.saturating_add(
                self.last_wall
                    .map(|previous| wall.saturating_sub(previous))
                    .unwrap_or_default(),
            );
        }
        let candidate = self
            .output_epoch
            .saturating_add(source.saturating_sub(self.source_epoch));
        let bound = wall.saturating_add(Duration::from_secs_f64(VIDEO_WALL_CLOCK_TOLERANCE_SECS));
        let output = candidate.clamp(self.last_output, bound.max(self.last_output));
        self.last_output = output;
        self.last_wall = Some(wall);
        (output, candidate > bound)
    }
}

// Follows a capture clock that runs at a different rate from the host clock
// (a device clock behind a host-time label) without letting processing delays
// in. The minimum hand-off lag (wall minus capture) over each window of frames
// the mux loop waited for ignores stalls, since some frames are always handed
// over promptly, but moves with real clock drift. The first window after the
// anchor is the reference, and a delivery delay that changes faster than a
// clock can drift (CLOCK_DRIFT_MAX_RATE) moves the reference. Once two consecutive windows sit more
// than CLOCK_DRIFT_ENGAGE beyond it in the same direction, every window sets the
// target, and the applied correction slews toward it by at most
// 1/CLOCK_DRIFT_SLEW_DIVISOR of each frame's capture interval. Host-clock
// sources never engage, so their stamps are unchanged.
#[cfg(not(target_os = "linux"))]
#[derive(Default)]
struct CaptureClockDrift {
    reference_lag_ns: Option<i128>,
    window_start: Option<Duration>,
    window_min_lag: Option<(i128, Duration)>,
    previous_window: Option<(i128, Duration)>,
    measured_change_ns: i128,
    measured_elapsed_ns: i128,
    pending_ns: Option<i128>,
    engaged: bool,
    target_ns: i128,
    correction_ns: i128,
    last_capture: Option<Duration>,
}

#[cfg(not(target_os = "linux"))]
const CLOCK_DRIFT_WINDOW: Duration = Duration::from_secs(1);
#[cfg(not(target_os = "linux"))]
const CLOCK_DRIFT_ENGAGE_NS: i128 = 25_000_000;
#[cfg(not(target_os = "linux"))]
const CLOCK_DRIFT_SLEW_DIVISOR: i128 = 20;
// 2%: faster than any capture clock drifts.
#[cfg(not(target_os = "linux"))]
const CLOCK_DRIFT_MAX_RATE_DIVISOR: i128 = 50;
// Slack for the minimum itself moving between windows.
#[cfg(not(target_os = "linux"))]
const CLOCK_DRIFT_JITTER_NS: i128 = 5_000_000;

#[cfg(not(target_os = "linux"))]
impl CaptureClockDrift {
    fn observe(&mut self, lag_ns: i128, wall: Duration, waited: bool) {
        if waited && self.window_min_lag.is_none_or(|(min, _)| lag_ns < min) {
            self.window_min_lag = Some((lag_ns, wall));
        }
        let start = *self.window_start.get_or_insert(wall);
        if wall.saturating_sub(start) < CLOCK_DRIFT_WINDOW {
            return;
        }
        self.window_start = Some(wall);
        let Some((window_min, sampled_at)) = self.window_min_lag.take() else {
            return;
        };
        let previous = self.previous_window.replace((window_min, sampled_at));
        let Some(reference) = self.reference_lag_ns else {
            self.reference_lag_ns = Some(window_min);
            return;
        };
        // A clock drifts at a rate: a change faster than CLOCK_DRIFT_MAX_RATE
        // since the previous measured window is the delivery delay changing (a
        // host-clock source handed over later or sooner), which moves the
        // reference instead.
        if let Some((previous_min, previous_sampled_at)) = previous {
            let step = window_min - previous_min;
            let elapsed_ns = sampled_at.abs_diff(previous_sampled_at).as_nanos() as i128;
            let max_drift_ns = elapsed_ns / CLOCK_DRIFT_MAX_RATE_DIVISOR;
            if step.abs() > max_drift_ns + CLOCK_DRIFT_JITTER_NS {
                // The step also holds the clock's drift since the previous
                // sample; keep that part, at the rate measured so far.
                let drift_ns = if self.measured_elapsed_ns > 0 {
                    (self.measured_change_ns * elapsed_ns / self.measured_elapsed_ns)
                        .clamp(-max_drift_ns, max_drift_ns)
                } else {
                    0
                };
                self.reference_lag_ns = Some(reference + step - drift_ns);
                self.pending_ns = None;
                return;
            }
            self.measured_change_ns += step;
            self.measured_elapsed_ns += elapsed_ns;
        }
        let residual = window_min - reference - self.target_ns;
        if self.engaged {
            self.target_ns += residual;
            return;
        }
        if residual.abs() <= CLOCK_DRIFT_ENGAGE_NS {
            self.pending_ns = None;
            return;
        }
        match self.pending_ns {
            Some(previous) if previous.signum() == residual.signum() => {
                self.engaged = true;
                self.target_ns += residual;
                self.pending_ns = None;
            }
            _ => self.pending_ns = Some(residual),
        }
    }

    fn correction_ns(&mut self, capture: Duration) -> i128 {
        let advanced = self
            .last_capture
            .map_or(0, |last| capture.saturating_sub(last).as_nanos() as i128);
        self.last_capture = Some(capture);
        let max_step = advanced / CLOCK_DRIFT_SLEW_DIVISOR;
        self.correction_ns += (self.target_ns - self.correction_ns).clamp(-max_step, max_step);
        self.correction_ns
    }

    fn expected_lag_ns(&self) -> Option<i128> {
        self.reference_lag_ns
            .map(|reference| reference + self.target_ns)
    }
}

struct VideoDriftTracker {
    #[cfg(target_os = "linux")]
    capture_timeline: CaptureInstantTimeline,
    #[cfg(not(target_os = "linux"))]
    capture_clock: Option<CaptureInstantTimeline>,
    #[cfg(not(target_os = "linux"))]
    min_capture_lag_secs: Option<f64>,
    #[cfg(not(target_os = "linux"))]
    clock_drift: CaptureClockDrift,
    #[cfg(not(target_os = "linux"))]
    last_capture: Option<Duration>,
    #[cfg(not(target_os = "linux"))]
    waited_for_frame: bool,
    #[cfg(target_os = "macos")]
    screen_callback_age: Option<Duration>,
    anchor: Option<(f64, f64)>,
    anchor_deferred: bool,
    warmup_end: Duration,
    #[cfg(not(target_os = "linux"))]
    screen_anchor: Option<Duration>,
    capped_frame_count: u64,
    clamp_warning_logged: bool,
}

impl VideoDriftTracker {
    fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            capture_timeline: CaptureInstantTimeline::default(),
            #[cfg(not(target_os = "linux"))]
            capture_clock: None,
            #[cfg(not(target_os = "linux"))]
            min_capture_lag_secs: None,
            #[cfg(not(target_os = "linux"))]
            clock_drift: CaptureClockDrift::default(),
            #[cfg(not(target_os = "linux"))]
            last_capture: None,
            #[cfg(not(target_os = "linux"))]
            waited_for_frame: true,
            #[cfg(target_os = "macos")]
            screen_callback_age: None,
            anchor: None,
            anchor_deferred: false,
            warmup_end: Duration::from_secs(2),
            #[cfg(not(target_os = "linux"))]
            screen_anchor: None,
            capped_frame_count: 0,
            clamp_warning_logged: false,
        }
    }

    // The anchor freezes its frame's source time into every later timestamp, so
    // it must not land on a frame the source clock stamped off its capture time:
    // one held a slot behind a skip, or one the cadence moved a display refresh
    // early or late (at 30 fps on a 60 Hz display one refresh is half a frame;
    // a frozen refresh left the rest of the screen track early in real-capture
    // runs 39955181207 and 39995941411). The next frame on its
    // capture time takes the anchor; past ANCHOR_DEFERRAL_LIMIT_SECS the anchor
    // is taken regardless, so a source the cadence keeps off its capture time
    // still anchors.
    fn defer_anchor(&mut self, deferred: bool) {
        self.anchor_deferred = deferred;
    }

    fn prepare_video_anchor(&mut self, clock: &SourceClockState, pause: Duration) {
        self.defer_anchor(clock.lag_pending() || clock.off_source_time());
        #[cfg(any(windows, all(test, not(target_os = "linux"))))]
        if self.anchor.is_none() {
            // Keep the original warmup boundary for stale handoffs even when
            // the screen picture itself moves off the predicted cadence.
            self.warmup_end = Duration::from_nanos(
                2_000_000_000_i64
                    .saturating_sub(clock.screen_cadence_delta_ns())
                    .max(0) as u64,
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.screen_anchor = clock
                .displaced_screen_ns()
                .map(|ns| capture_elapsed(ns.min(i64::MAX as u64) as i64, pause));
        }
        #[cfg(target_os = "linux")]
        let _ = pause;
    }

    // Whether the mux loop was idle waiting for this frame (the delay since
    // capture happened before the hand-off) or the frame was already queued
    // behind the loop (a mux-side delay, where the capture time is the right
    // stamp whatever the delay).
    fn waited_for_frame(&mut self, waited: bool) {
        #[cfg(not(target_os = "linux"))]
        {
            self.waited_for_frame = waited;
        }
        #[cfg(target_os = "linux")]
        let _ = waited;
    }

    // Post-warmup video PTS are pinned to the wall clock, but anchored at the
    // warmup boundary's *source content time* rather than rebased onto the
    // absolute wall clock. The capture pipeline's startup latency makes the
    // source content clock lag the pipeline wall clock by a fixed amount (the
    // first frame arrives hundreds of ms after the pipeline starts). Rebasing the
    // output onto the absolute wall clock therefore injects that startup latency
    // as a one-time forward step at the boundary, freezing the video for the
    // latency duration and leaving every later frame behind the audio leg — which
    // is timestamped on its own content clock (samples since the first sample,
    // zeroed at the first frame just like video) and never wall-rebased. Anchoring
    // at the boundary keeps the output continuous with the warmup phase (which
    // emits raw source content time) so video and audio keep their shared zero.
    // The wall-clock *delta* from the anchor is still used, so collapsed capture
    // gaps (e.g. a static screen where the OS stops delivering frames) are covered
    // and long-run source-clock drift stays bounded to the wall clock.
    fn calculate_timestamp(
        &mut self,
        camera_duration: Duration,
        wall_clock_elapsed: Duration,
    ) -> Duration {
        let camera_secs = camera_duration.as_secs_f64();
        let wall_clock_secs = wall_clock_elapsed.as_secs_f64();
        let max_allowed_secs = wall_clock_secs + VIDEO_WALL_CLOCK_TOLERANCE_SECS;

        if self.anchor.is_none()
            && ((self.anchor_deferred && wall_clock_secs < ANCHOR_DEFERRAL_LIMIT_SECS)
                || wall_clock_secs < 2.0
                || camera_duration < self.warmup_end)
        {
            let result_secs = camera_secs.min(max_allowed_secs);
            if result_secs < camera_secs {
                self.capped_frame_count += 1;
            }
            return Duration::from_secs_f64(result_secs);
        }

        let (anchor_camera_secs, anchor_wall_secs) = *self.anchor.get_or_insert_with(|| {
            debug!(
                wall_clock_secs,
                camera_secs,
                baseline_offset_secs = camera_secs - wall_clock_secs,
                "Anchoring video output timeline at warmup boundary"
            );
            (camera_secs, wall_clock_secs)
        });

        let corrected_secs = anchor_camera_secs + (wall_clock_secs - anchor_wall_secs).max(0.0);

        let final_secs = corrected_secs.min(max_allowed_secs);
        if final_secs < corrected_secs {
            self.capped_frame_count += 1;
            if !self.clamp_warning_logged {
                warn!(
                    corrected_secs,
                    wall_clock_secs,
                    anchor_camera_secs,
                    anchor_wall_secs,
                    "Video timestamp exceeded wall-clock bound, clamping"
                );
                self.clamp_warning_logged = true;
            }
        }

        Duration::from_secs_f64(final_secs)
    }

    // Sources stamped on the host monotonic clock (the clock the wall clock
    // reads): up to and including the warmup anchor this is exactly
    // `calculate_timestamp`. After the anchor each frame advances from the
    // anchor by its own capture-time delta instead of the wall-clock delta,
    // because the wall clock here is when the mux loop processed the frame:
    // any hand-off delay, mux stall or drain burst would move the frame by that
    // delay, and a stall on the anchor frame would shift every later frame.
    // Both clocks run at the same rate, so dropping the processing delay is the
    // only difference. The wall clock still sizes the bridge over a detected
    // source discontinuity, and stamps the frames whose capture time cannot be
    // trusted, exactly as before.
    #[cfg(not(target_os = "linux"))]
    fn calculate_capture_timestamp(
        &mut self,
        source_duration: Duration,
        capture_elapsed: Duration,
        wall_clock_elapsed: Duration,
        discontinuity: bool,
    ) -> Duration {
        // How long after its capture time the frame reached the mux loop. Its
        // minimum since the last source clock discontinuity is the clocks'
        // base offset plus the quickest hand-off.
        let lag_ns = wall_clock_elapsed.as_nanos() as i128 - capture_elapsed.as_nanos() as i128;
        #[cfg(target_os = "macos")]
        let callback_age = self.screen_callback_age.take();
        #[cfg(not(target_os = "macos"))]
        let callback_age: Option<Duration> = None;
        let previous_capture = self.last_capture.replace(capture_elapsed);
        let lag_secs = lag_ns as f64 / 1e9;
        let min_lag_secs = match self.min_capture_lag_secs {
            Some(min) if !discontinuity => min,
            _ => lag_secs,
        };

        let (Some(timeline), Some((anchor_camera_secs, anchor_wall_secs))) =
            (self.capture_clock.as_mut(), self.anchor)
        else {
            self.min_capture_lag_secs = Some(min_lag_secs.min(lag_secs));
            let output = self.calculate_timestamp(source_duration, wall_clock_elapsed);
            if self.anchor.is_some() {
                // At the deferral limit a repeated WGC picture can be stamped
                // later than capture. Advance from the same point in both clocks
                // so this one fallback cannot shift every subsequent picture.
                self.capture_clock = Some(CaptureInstantTimeline::continuing(
                    self.screen_anchor.unwrap_or(capture_elapsed),
                    source_duration,
                    output,
                    wall_clock_elapsed,
                ));
            }
            return output;
        };

        if discontinuity {
            self.min_capture_lag_secs = Some(lag_secs);
            self.clock_drift = CaptureClockDrift::default();
            self.clock_drift.correction_ns(capture_elapsed);
            let (output, capped) = timeline.calculate(capture_elapsed, wall_clock_elapsed, true);
            self.capped_frame_count += u64::from(capped);
            return output;
        }

        // Fall back to a bounded timestamp for this frame only:
        // - ahead of the wall-clock bound: a frame captured on the host clock
        //   cannot be stamped after the moment it is processed, so its source
        //   clock jumped forward by less than the anomaly tracker's threshold;
        // - more than a second older than its hand-off to an idle mux loop:
        //   ScreenCaptureKit has delivered a frame whose timestamp predated its
        //   picture by 1.8 s after a static screen. Frames handed over late by
        //   less (scheduling or capture-service stalls, whose timestamps were
        //   exact in every measured case) and frames queued behind a mux stall
        //   keep their capture time.
        let expected_lag_ns = self
            .clock_drift
            .expected_lag_ns()
            .unwrap_or((min_lag_secs * 1e9) as i128);
        let expected_lag_secs = expected_lag_ns as f64 / 1e9;
        // The first frame after the source went quiet is stamped from its
        // hand-off when its capture time is clearly older than that:
        // ScreenCaptureKit gave the first picture after a static screen a
        // timestamp 229 ms (once 1.8 s) before the picture existed. At this
        // point a stale timestamp and a correct one delivered late look the
        // same. A verified screen callback bounds when the picture existed,
        // even when it ran late itself and the mux was still asleep.
        let after_gap = previous_capture
            .is_some_and(|previous| capture_elapsed.saturating_sub(previous) > SOURCE_GAP);
        let handed_over_late_ns = lag_ns - expected_lag_ns;
        let late_after_gap =
            self.waited_for_frame && after_gap && handed_over_late_ns > STALE_AFTER_GAP_NS;
        let stale = self.waited_for_frame && lag_secs - expected_lag_secs > STALE_CAPTURE_SECS;
        let delayed_after_callback =
            (late_after_gap || stale) && callback_age.is_some_and(timely_screen_callback);
        let late_callback = callback_age.filter(|age| {
            (late_after_gap || stale)
                && !delayed_after_callback
                && handed_over_late_ns - age.as_nanos() as i128 > STALE_AFTER_GAP_NS
        });
        let timeline_capture = if late_after_gap && !delayed_after_callback {
            capture_elapsed.saturating_add(
                late_callback.unwrap_or_else(|| Duration::from_nanos(handed_over_late_ns as u64)),
            )
        } else {
            capture_elapsed
        };
        let corrected_capture = Duration::from_nanos(
            (timeline_capture.as_nanos() as i128 + self.clock_drift.correction_ns(capture_elapsed))
                .clamp(0, i128::from(u64::MAX)) as u64,
        );
        let bound = wall_clock_elapsed
            .saturating_add(Duration::from_secs_f64(VIDEO_WALL_CLOCK_TOLERANCE_SECS));
        // Ahead only when both the corrected and the source's own capture time
        // are: a drift correction that overshoots on its own is clamped by the
        // timeline instead, so those frames still reach the estimator that
        // takes it back.
        let ahead = timeline.candidate(corrected_capture) > bound
            && timeline.candidate(capture_elapsed) > bound;
        if ahead || (stale && !delayed_after_callback) {
            if !self.clamp_warning_logged {
                warn!(
                    ahead,
                    lag_ms = (lag_secs - expected_lag_secs) * 1000.0,
                    "Video capture time not trusted for this frame, using a bounded fallback"
                );
                self.clamp_warning_logged = true;
            }
            self.capped_frame_count += u64::from(ahead);
            let wall_secs =
                anchor_camera_secs + (wall_clock_elapsed.as_secs_f64() - anchor_wall_secs).max(0.0);
            let mut fallback = Duration::from_secs_f64(wall_secs);
            if !ahead && let Some(age) = late_callback {
                fallback = fallback.min(timeline.candidate(capture_elapsed.saturating_add(age)));
            }
            return timeline.place(fallback, wall_clock_elapsed);
        }

        // Keep the drift estimator's original observations and window boundaries.
        // Even observing a queued frame can close a window and change a later hold.
        if !stale {
            self.min_capture_lag_secs = Some(min_lag_secs.min(lag_secs));
            self.clock_drift
                .observe(lag_ns, wall_clock_elapsed, self.waited_for_frame);
        }
        if delayed_after_callback {
            debug!(
                lag_ms = handed_over_late_ns as f64 / 1e6,
                "Preserving screen timestamp after timely callback"
            );
        }
        let (output, capped) = timeline.calculate(corrected_capture, wall_clock_elapsed, false);
        self.capped_frame_count += u64::from(capped);
        output
    }

    fn baseline_offset_secs(&self) -> Option<f64> {
        self.anchor
            .map(|(camera_secs, wall_secs)| camera_secs - wall_secs)
    }

    fn capped_frame_count(&self) -> u64 {
        self.capped_frame_count
    }
}
// `capture_elapsed` is the frame's own capture time since the recording's
// `Timestamps` base (unsmoothed, pauses excised); only its deltas are used.
fn calculate_video_timestamp(
    tracker: &mut VideoDriftTracker,
    source_timestamp: Timestamp,
    source_duration: Duration,
    capture_elapsed: Duration,
    wall_elapsed: Duration,
    discontinuity: bool,
) -> Duration {
    #[cfg(target_os = "linux")]
    {
        let _ = capture_elapsed;
        if matches!(source_timestamp, Timestamp::Instant(_)) {
            // Linux capture stamps the same monotonic clock as the consumer. Arrival
            // latency is not device-clock drift and must not replace capture cadence.
            let (duration, capped) =
                tracker
                    .capture_timeline
                    .calculate(source_duration, wall_elapsed, discontinuity);
            tracker.capped_frame_count += u64::from(capped);
            return duration;
        }
    }
    #[cfg(not(target_os = "linux"))]
    if stamped_on_host_clock(&source_timestamp) {
        return tracker.calculate_capture_timestamp(
            source_duration,
            capture_elapsed,
            wall_elapsed,
            discontinuity,
        );
    }
    tracker.calculate_timestamp(source_duration, wall_elapsed)
}

// Capture clocks that are the wall clock's own monotonic host clock, so their
// deltas carry no drift against it. SystemTime can be stepped and slewed.
#[cfg(not(target_os = "linux"))]
fn stamped_on_host_clock(timestamp: &Timestamp) -> bool {
    match timestamp {
        Timestamp::Instant(_) => true,
        #[cfg(target_os = "macos")]
        Timestamp::MachAbsoluteTime(_) => true,
        #[cfg(windows)]
        Timestamp::PerformanceCounter(_) => true,
        Timestamp::SystemTime(_) => false,
    }
}

// Offsets capture times so ones before the recording's base (a source clock
// reset behind it) keep their order; only differences between capture times
// and the minimum hand-off lag are used, so the offset cancels.
const CAPTURE_TIME_OFFSET_NS: i128 = 1 << 62;

// The first frame stays at the track's start, the arm point; every later
// frame moves by the first frame's lead over it.
fn shift_from_origin(
    duration: Duration,
    is_first_frame: bool,
    origin_lead: Option<(Instant, Duration)>,
) -> Duration {
    match origin_lead {
        Some((_, lead)) if !is_first_frame => duration + lead,
        _ => duration,
    }
}

fn lead_back(master_ns: u64, origin_lead: Option<(Instant, Duration)>) -> u64 {
    let lead_ns = origin_lead.map_or(0, |(_, lead)| lead.as_nanos() as u64);
    master_ns.saturating_sub(lead_ns)
}

fn capture_elapsed(raw_ns: i64, total_pause: Duration) -> Duration {
    let ns = i128::from(raw_ns) - total_pause.as_nanos() as i128 + CAPTURE_TIME_OFFSET_NS;
    Duration::from_nanos(ns.clamp(0, i128::from(u64::MAX)) as u64)
}

// The next item, and whether the mux loop had to wait for it (nothing was
// queued) rather than taking a frame that was already behind it.
async fn next_frame<S: futures::Stream + Unpin>(rx: &mut S) -> (Option<S::Item>, bool) {
    use futures::{FutureExt, StreamExt};
    match rx.next().now_or_never() {
        Some(item) => (item, false),
        None => (rx.next().await, true),
    }
}

const DEFAULT_VIDEO_SOURCE_CHANNEL_CAPACITY: usize = 300;

fn get_video_source_channel_capacity() -> usize {
    std::env::var("CAP_VIDEO_SOURCE_BUFFER_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_VIDEO_SOURCE_CHANNEL_CAPACITY)
}

pub struct TimestampAnomalyTracker {
    stream_name: &'static str,
    anomaly_count: u64,
    consecutive_anomalies: u64,
    total_backward_skew_secs: f64,
    max_backward_skew_secs: f64,
    total_forward_skew_secs: f64,
    max_forward_skew_secs: f64,
    last_valid_duration: Option<Duration>,
    first_frame_baseline: Option<Duration>,
    accumulated_compensation_secs: f64,
    resync_count: u64,
    did_resync: bool,
    wall_clock_start: Option<Instant>,
    last_valid_wall_clock: Option<Instant>,
    wall_clock_confirmed_jumps: u64,
}

impl TimestampAnomalyTracker {
    pub fn new(stream_name: &'static str) -> Self {
        Self {
            stream_name,
            anomaly_count: 0,
            consecutive_anomalies: 0,
            total_backward_skew_secs: 0.0,
            max_backward_skew_secs: 0.0,
            total_forward_skew_secs: 0.0,
            max_forward_skew_secs: 0.0,
            last_valid_duration: None,
            first_frame_baseline: None,
            accumulated_compensation_secs: 0.0,
            resync_count: 0,
            did_resync: false,
            wall_clock_start: None,
            last_valid_wall_clock: None,
            wall_clock_confirmed_jumps: 0,
        }
    }

    pub fn process_timestamp(
        &mut self,
        timestamp: Timestamp,
        timestamps: Timestamps,
        wall_elapsed: Duration,
    ) -> Result<Duration, TimestampAnomalyError> {
        let now = Instant::now();

        if self.wall_clock_start.is_none() {
            self.wall_clock_start = Some(now);
        }

        let signed_secs = timestamp.signed_duration_since_secs(timestamps);

        if signed_secs < 0.0 {
            return self.handle_backward_timestamp(signed_secs);
        }

        let signed_duration = Duration::from_secs_f64(signed_secs);
        let baseline = self.first_frame_baseline.get_or_insert(signed_duration);
        let baseline_adjusted = signed_duration.saturating_sub(*baseline);
        let adjusted_secs =
            (baseline_adjusted.as_secs_f64() + self.accumulated_compensation_secs).max(0.0);
        let adjusted = Duration::from_secs_f64(adjusted_secs);

        if let Some(last) = self.last_valid_duration
            && let Some(forward_jump) = adjusted.checked_sub(last)
        {
            let jump_secs = forward_jump.as_secs_f64();
            if jump_secs > LARGE_FORWARD_JUMP_SECS {
                let result = self.handle_forward_jump(last, adjusted, jump_secs, now, wall_elapsed);
                self.last_valid_wall_clock = Some(now);
                return result;
            }
        }

        if self.consecutive_anomalies > 0 {
            info!(
                stream = self.stream_name,
                burst_length = self.consecutive_anomalies,
                total_anomalies = self.anomaly_count,
                resync_count = self.resync_count,
                "Timestamp anomaly burst resolved - valid timestamps resumed"
            );
            self.consecutive_anomalies = 0;
        }
        self.last_valid_duration = Some(adjusted);
        self.last_valid_wall_clock = Some(now);
        Ok(adjusted)
    }

    fn handle_backward_timestamp(
        &mut self,
        signed_secs: f64,
    ) -> Result<Duration, TimestampAnomalyError> {
        let skew_secs = signed_secs.abs();
        self.anomaly_count += 1;
        self.consecutive_anomalies += 1;
        self.total_backward_skew_secs += skew_secs;
        if skew_secs > self.max_backward_skew_secs {
            self.max_backward_skew_secs = skew_secs;
        }

        if self.consecutive_anomalies >= CONSECUTIVE_ANOMALY_ERROR_THRESHOLD {
            error!(
                stream = self.stream_name,
                consecutive = self.consecutive_anomalies,
                total_anomalies = self.anomaly_count,
                max_backward_skew_secs = self.max_backward_skew_secs,
                "Timestamp anomaly threshold exceeded - too many consecutive backward timestamps"
            );
            return Err(TimestampAnomalyError::TooManyConsecutiveAnomalies {
                count: self.consecutive_anomalies,
            });
        }

        if skew_secs >= LARGE_BACKWARD_JUMP_SECS {
            warn!(
                stream = self.stream_name,
                backward_secs = skew_secs,
                consecutive = self.consecutive_anomalies,
                total_anomalies = self.anomaly_count,
                resync_count = self.resync_count,
                "Large backward timestamp jump detected (clock skew?), compensating"
            );

            self.accumulated_compensation_secs += skew_secs;
            self.resync_count += 1;
            self.did_resync = true;
            self.consecutive_anomalies = 0;

            let adjusted = self.last_valid_duration.unwrap_or(Duration::ZERO);

            return Ok(adjusted);
        }

        if self.consecutive_anomalies == 1 {
            debug!(
                stream = self.stream_name,
                backward_secs = skew_secs,
                "Minor backward timestamp detected, using last valid"
            );
        }

        Ok(self.last_valid_duration.unwrap_or(Duration::ZERO))
    }

    fn handle_forward_jump(
        &mut self,
        last: Duration,
        current: Duration,
        jump_secs: f64,
        now: Instant,
        wall_elapsed: Duration,
    ) -> Result<Duration, TimestampAnomalyError> {
        let arrival_confirmed = self.last_valid_wall_clock.is_some_and(|last_wc| {
            let wall_clock_gap_secs = now.duration_since(last_wc).as_secs_f64();
            wall_clock_gap_secs >= jump_secs * 0.5
        });
        // A frame captured in real time can never be stamped ahead of the
        // wall clock, so a jump landing at-or-behind it is a real delivery
        // gap even when downstream queueing bunched the arrivals together
        // (a loaded encoder drains the pre-gap backlog and the post-gap
        // frame back-to-back, defeating the arrival-spacing check above).
        // Only future-stamped jumps are source-clock glitches.
        let within_wall_clock =
            current.as_secs_f64() <= wall_elapsed.as_secs_f64() + FORWARD_JUMP_WALL_TOLERANCE_SECS;
        let wall_clock_confirmed = arrival_confirmed || within_wall_clock;

        self.total_forward_skew_secs += jump_secs;
        if jump_secs > self.max_forward_skew_secs {
            self.max_forward_skew_secs = jump_secs;
        }

        if wall_clock_confirmed {
            // Frame delivery paused for about as long as the timestamp jump:
            // this is a real gap (static screen, stream restart, sleep/wake),
            // not a source-clock glitch. The gap must stay in the timeline —
            // collapsing it desyncs video from audio whenever it happens
            // before the wall-clock anchor exists to re-expand it.
            let wall_clock_gap_secs = self
                .last_valid_wall_clock
                .map(|wc| now.duration_since(wc).as_secs_f64())
                .unwrap_or(0.0);

            self.wall_clock_confirmed_jumps += 1;
            self.consecutive_anomalies = 0;
            self.last_valid_duration = Some(current);

            info!(
                stream = self.stream_name,
                forward_secs = jump_secs,
                wall_clock_gap_secs = format!("{:.3}", wall_clock_gap_secs),
                last_valid_ms = last.as_millis(),
                current_ms = current.as_millis(),
                resync_count = self.resync_count,
                confirmed_jumps = self.wall_clock_confirmed_jumps,
                "Wall-clock-confirmed forward jump (gap in frame delivery), accepting new baseline"
            );

            return Ok(current);
        }

        let expected_increment = Duration::from_millis(33);
        let adjusted = last.saturating_add(expected_increment);

        let compensation_secs = current.as_secs_f64() - adjusted.as_secs_f64();
        self.accumulated_compensation_secs -= compensation_secs;
        self.resync_count += 1;
        self.did_resync = true;

        {
            self.anomaly_count += 1;

            let wall_clock_gap_secs = self
                .last_valid_wall_clock
                .map(|wc| now.duration_since(wc).as_secs_f64())
                .unwrap_or(0.0);

            warn!(
                stream = self.stream_name,
                forward_secs = jump_secs,
                wall_clock_gap_secs = format!("{:.3}", wall_clock_gap_secs),
                last_valid_ms = last.as_millis(),
                current_ms = current.as_millis(),
                total_anomalies = self.anomaly_count,
                resync_count = self.resync_count,
                compensation_applied_secs = format!("{:.3}", compensation_secs),
                accumulated_compensation_secs =
                    format!("{:.3}", self.accumulated_compensation_secs),
                "Spurious forward timestamp jump (source clock glitch), resyncing timeline"
            );
        }

        self.last_valid_duration = Some(adjusted);
        self.consecutive_anomalies = 0;

        Ok(adjusted)
    }

    pub fn log_stats_if_notable(&self) {
        if self.anomaly_count == 0 && self.wall_clock_confirmed_jumps == 0 {
            return;
        }

        info!(
            stream = self.stream_name,
            anomaly_count = self.anomaly_count,
            wall_clock_confirmed_jumps = self.wall_clock_confirmed_jumps,
            total_backward_skew_secs = format!("{:.3}", self.total_backward_skew_secs),
            max_backward_skew_secs = format!("{:.3}", self.max_backward_skew_secs),
            total_forward_skew_secs = format!("{:.3}", self.total_forward_skew_secs),
            max_forward_skew_secs = format!("{:.3}", self.max_forward_skew_secs),
            resync_count = self.resync_count,
            accumulated_compensation_secs = format!("{:.3}", self.accumulated_compensation_secs),
            "Timestamp anomaly statistics"
        );
    }

    pub fn anomaly_count(&self) -> u64 {
        self.anomaly_count
    }

    pub fn take_resync_flag(&mut self) -> bool {
        let flag = self.did_resync;
        self.did_resync = false;
        flag
    }
}

#[derive(Debug, Clone)]
pub enum TimestampAnomalyError {
    TooManyConsecutiveAnomalies { count: u64 },
}

struct SharedPauseStateInner {
    paused_at: Option<Duration>,
    offset: Duration,
}

#[derive(Clone)]
pub struct SharedPauseState {
    flag: Arc<AtomicBool>,
    inner: Arc<std::sync::Mutex<SharedPauseStateInner>>,
}

impl SharedPauseState {
    #[cfg(windows)]
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        self.flag.clone()
    }

    pub fn new(flag: Arc<AtomicBool>) -> Self {
        Self {
            flag,
            inner: Arc::new(std::sync::Mutex::new(SharedPauseStateInner {
                paused_at: None,
                offset: Duration::ZERO,
            })),
        }
    }

    pub fn adjust(&self, timestamp: Duration) -> anyhow::Result<Option<Duration>> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {e}"))?;

        if self.flag.load(Ordering::Acquire) {
            if inner.paused_at.is_none() {
                inner.paused_at = Some(timestamp);
            }
            return Ok(None);
        }

        if let Some(start) = inner.paused_at.take() {
            let delta = match timestamp.checked_sub(start) {
                Some(d) => d,
                None => {
                    warn!(
                        resume_at = ?start,
                        current = ?timestamp,
                        "Timestamp anomaly: frame timestamp went backward during unpause (clock skew?), treating as zero delta"
                    );
                    Duration::ZERO
                }
            };

            inner.offset = match inner.offset.checked_add(delta) {
                Some(o) => o,
                None => {
                    warn!(
                        offset = ?inner.offset,
                        delta = ?delta,
                        "Timestamp anomaly: pause offset overflow, clamping to MAX"
                    );
                    Duration::MAX
                }
            };
        }

        let adjusted = match timestamp.checked_sub(inner.offset) {
            Some(t) => t,
            None => {
                warn!(
                    timestamp = ?timestamp,
                    offset = ?inner.offset,
                    "Timestamp anomaly: adjusted timestamp underflow (clock skew?), using zero"
                );
                Duration::ZERO
            }
        };

        Ok(Some(adjusted))
    }
}

#[derive(Clone, Copy)]
struct CapturePause {
    start: Instant,
    end: Option<Instant>,
}

impl CapturePause {
    fn duration_before(self, instant: Instant) -> Duration {
        self.end
            .unwrap_or(instant)
            .min(instant)
            .saturating_duration_since(self.start)
    }
}

struct SharedWallClockPauseInner {
    capture_pauses: Vec<CapturePause>,
    pause_started_at: Option<std::time::Instant>,
    total_pause_duration: Duration,
}

#[derive(Clone)]
pub struct SharedWallClockPause {
    flag: Arc<AtomicBool>,
    inner: Arc<std::sync::Mutex<SharedWallClockPauseInner>>,
}

impl SharedWallClockPause {
    pub fn new(flag: Arc<AtomicBool>) -> Self {
        Self {
            flag,
            inner: Arc::new(std::sync::Mutex::new(SharedWallClockPauseInner {
                capture_pauses: Vec::new(),
                pause_started_at: None,
                total_pause_duration: Duration::ZERO,
            })),
        }
    }

    fn set_paused_at(&self, paused: bool, instant: Instant) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        let active = inner
            .capture_pauses
            .last_mut()
            .filter(|pause| pause.end.is_none());
        match (paused, active) {
            (true, None) => inner.capture_pauses.push(CapturePause {
                start: instant,
                end: None,
            }),
            (false, Some(pause)) => pause.end = Some(instant.max(pause.start)),
            _ => {}
        }
        // The wall-clock total `check` reports advances here too, with the
        // same instants: a static screen sends no video frame through
        // `check` across Pause and Resume, and video must still remove
        // exactly the pause mixed audio removes.
        if paused {
            inner.pause_started_at.get_or_insert(instant);
        } else if let Some(started) = inner.pause_started_at.take() {
            inner.total_pause_duration = inner
                .total_pause_duration
                .saturating_add(instant.saturating_duration_since(started));
        }
        self.flag.store(paused, Ordering::Release);
    }

    #[cfg(target_os = "macos")]
    fn screen_callback_age(
        age: Option<Duration>,
        timestamp: Timestamp,
        timestamps: Timestamps,
        total_pause: Duration,
        resumed_at: Option<Instant>,
    ) -> Option<Duration> {
        age.filter(|_| {
            matches!(timestamp, Timestamp::MachAbsoluteTime(_))
                && (total_pause.is_zero()
                    || resumed_at.is_some_and(|resume| {
                        timestamps.instant() + timestamp.duration_since(timestamps) >= resume
                    }))
        })
    }

    fn captured_pause_duration(&self, instant: Instant) -> Duration {
        let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner
            .capture_pauses
            .iter()
            .map(|pause| pause.duration_before(instant))
            .sum()
    }

    fn unpaused_offset(&self, timestamps: Timestamps, offset: Duration) -> Duration {
        offset.saturating_sub(self.captured_pause_duration(timestamps.instant() + offset))
    }

    fn captured_audio_ranges(
        &self,
        frame: &AudioFrame,
        timestamps: Timestamps,
        rate: u32,
    ) -> Option<Vec<(usize, usize, Duration)>> {
        let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if inner.capture_pauses.is_empty() {
            return None;
        }
        let start = timestamps.instant() + frame.timestamp.duration_since(timestamps);
        let samples = frame.inner.samples();
        let index = |instant: Instant| {
            (instant.saturating_duration_since(start).as_nanos() * u128::from(rate))
                .div_ceil(1_000_000_000)
                .min(samples as u128) as usize
        };
        let mut ranges = Vec::new();
        let mut cursor = 0;
        for pause in &inner.capture_pauses {
            let begin = index(pause.start);
            if cursor < begin {
                ranges.push((cursor, begin));
            }
            cursor = cursor.max(pause.end.map(index).unwrap_or(samples));
        }
        if cursor < samples {
            ranges.push((cursor, samples));
        }
        Some(
            ranges
                .into_iter()
                .map(|(begin, end)| {
                    let instant = start
                        + Duration::from_nanos(
                            (begin as u128 * 1_000_000_000 / u128::from(rate)) as u64,
                        );
                    let paused = inner
                        .capture_pauses
                        .iter()
                        .map(|pause| pause.duration_before(instant))
                        .sum();
                    (begin, end, paused)
                })
                .collect(),
        )
    }

    pub fn check(&self) -> (bool, Duration) {
        let (paused, total, _) = self.check_with_resume();
        (paused, total)
    }

    fn check_with_resume(&self) -> (bool, Duration, Option<Instant>) {
        let mut inner = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        // Read under the lock `set_paused_at` holds while it updates both,
        // so a stale flag cannot end a pause it just started.
        let is_paused = self.flag.load(Ordering::Acquire);

        if is_paused {
            if inner.pause_started_at.is_none() {
                inner.pause_started_at = Some(std::time::Instant::now());
            }
        } else if let Some(started) = inner.pause_started_at.take() {
            let delta = started.elapsed();
            inner.total_pause_duration = inner.total_pause_duration.saturating_add(delta);
            debug!(
                pause_delta_ms = delta.as_millis(),
                total_pause_ms = inner.total_pause_duration.as_millis(),
                "Shared pause state: resumed"
            );
        }

        (
            is_paused,
            inner.total_pause_duration,
            inner.capture_pauses.last().and_then(|p| p.end),
        )
    }

    pub fn total_pause_duration(&self) -> Duration {
        match self.inner.lock() {
            Ok(guard) => guard.total_pause_duration,
            Err(poisoned) => poisoned.into_inner().total_pause_duration,
        }
    }
}

pub struct OnceSender<T>(Option<oneshot::Sender<T>>);

impl<T> OnceSender<T> {
    pub fn send(&mut self, v: T) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(v);
        }
    }
}

impl OutputPipeline {
    pub fn builder(path: PathBuf) -> OutputPipelineBuilder<NoVideo> {
        let timestamps = Timestamps::now();
        OutputPipelineBuilder::<NoVideo> {
            path,
            video: NoVideo,
            instant_audio_stop: false,
            audio_sources: vec![],
            timestamps,
            master_clock: None,
            audio_anchor: AudioAnchor::FirstFrame,
            start_gate: None,
        }
    }
}

/// Where the audio track's timeline zero (and therefore its persisted
/// `start_time`) is anchored.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AudioAnchor {
    /// Timeline zero is the capture timestamp of the first frame the muxer
    /// sees. Right for device-backed sources (microphone, camera audio):
    /// the device produces samples continuously once live, so the first
    /// frame marks "device ready" and downstream start-time alignment cuts
    /// all tracks to the latest-starting device.
    FirstFrame,
    /// Timeline zero is the pipeline epoch; silence is synthesized from the
    /// epoch up to the first captured frame. Right for intermittent sources
    /// (WASAPI loopback system audio) where the first packet marks "first
    /// sound played", not "source ready" — anchoring such a track at its
    /// first frame would let a late first sound become the cross-track
    /// alignment anchor and cut the head off every other track.
    PipelineEpoch,
}

/// macOS and Windows confirm a failed pipeline's Stop from its own joined
/// tasks. Linux confirms through its lifecycle scopes instead.
const STOP_CONFIRMED_BY_JOINED_TASKS: bool = cfg!(any(test, target_os = "macos", windows));

/// A pipeline that already ended keeps nothing capturing once every one of
/// its tasks has exited and its sources stopped. Stop can then confirm
/// capture ended and report the failure as unusable media.
#[derive(Default)]
pub(crate) struct CaptureExit {
    source_stop_failed: AtomicBool,
    joined: AtomicBool,
    #[cfg(target_os = "macos")]
    instant_video: OnceLock<InstantVideoFinish>,
    #[cfg(windows)]
    screen_not_delivering: AtomicBool,
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
pub struct InstantVideoFinish(Arc<InstantVideoWait>);

#[cfg(target_os = "macos")]
struct InstantVideoWait {
    requested_at: Instant,
    deadline: Instant,
    drain_delayed: AtomicBool,
    state: atomic::AtomicU8,
}

#[cfg(target_os = "macos")]
impl InstantVideoFinish {
    const OPEN: u8 = 0;
    const WAITING: u8 = 1;
    const CLOSED: u8 = 2;

    fn new(requested_at: Instant, deadline: Instant) -> Self {
        Self(Arc::new(InstantVideoWait {
            requested_at,
            deadline,
            drain_delayed: AtomicBool::new(false),
            state: atomic::AtomicU8::new(Self::OPEN),
        }))
    }

    fn padding_end(
        &self,
        observed: Instant,
        epoch: Instant,
        pause: &SharedWallClockPause,
    ) -> Duration {
        let end = observed.min(self.0.requested_at);
        end.saturating_duration_since(epoch)
            .saturating_sub(pause.captured_pause_duration(end))
    }

    fn drain_timeout(&self, overrun: Duration) {
        if overrun >= Duration::from_millis(500) {
            self.0.drain_delayed.store(true, Ordering::Release);
        }
    }

    async fn wait_for_completion(&self, done: DoneFut, timeout: Duration) -> anyhow::Result<()> {
        struct Owner<'a>(&'a atomic::AtomicU8);
        impl Drop for Owner<'_> {
            fn drop(&mut self) {
                self.0.store(InstantVideoFinish::CLOSED, Ordering::Release);
            }
        }
        let _owner = Owner(&self.0.state);
        if tokio::time::timeout(timeout, done.clone()).await.is_err() {
            // A late claim must never reopen a Stop whose caller already left.
            if self.0.state.compare_exchange(
                Self::OPEN,
                Self::CLOSED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) != Err(Self::WAITING)
            {
                anyhow::bail!(
                    "Pipeline stop timed out after {}s — tasks may still be running",
                    timeout.as_secs()
                );
            }
            warn!("Capture stopped, waiting for the original Instant video writer");
            if tokio::time::timeout_at(self.0.deadline.into(), done)
                .await
                .is_err()
            {
                anyhow::bail!(
                    "Instant video finalization timed out; the writer may still be running"
                );
            }
        }
        // Stop reads the shared future again to classify the actual media result.
        Ok(())
    }

    pub(crate) fn is_waiting(&self) -> bool {
        self.0.state.load(Ordering::Acquire) == Self::WAITING
    }

    pub(crate) fn writer_claimed(&self, writer_delayed: bool) -> Option<Instant> {
        if (writer_delayed || self.0.drain_delayed.load(Ordering::Acquire))
            && Instant::now() < self.0.deadline
            && matches!(
                self.0.state.compare_exchange(
                    Self::OPEN,
                    Self::WAITING,
                    Ordering::AcqRel,
                    Ordering::Acquire
                ),
                Ok(_) | Err(Self::WAITING)
            )
        {
            return Some(self.0.deadline);
        }
        None
    }
}

/// Where a screen source reports, when it answers Stop, whether it was still
/// delivering frames. Every place in a source that answers Stop calls
/// [`Self::report`] with its own reason; nothing outside the source asks a
/// device. A report may come from another thread after the Stop reply: it
/// counts as long as it lands before the pipeline's tasks have all ended.
#[cfg(windows)]
#[derive(Clone)]
pub(crate) struct ScreenCaptureAtStop(Arc<CaptureExit>);

#[cfg(windows)]
impl ScreenCaptureAtStop {
    pub(crate) fn report(&self, delivering: bool) {
        if !delivering {
            self.0.screen_not_delivering.store(true, Ordering::Release);
        }
    }
}

pub struct SetupCtx {
    tasks: TaskPool,
    instant_audio_stop: bool,
    instant_content: Option<PathBuf>,
    first_unsent_audio: Option<Arc<OnceLock<Timestamp>>>,
    health_tx: HealthSender,
    master_clock: Arc<MasterClock>,
    stop_token: CancellationToken,
    stop_signal: PipelineStopSignal,
    digital_silence_ms: Arc<AtomicU64>,
    capture_exit: Arc<CaptureExit>,
}

impl SetupCtx {
    fn new(
        health_tx: HealthSender,
        master_clock: Arc<MasterClock>,
        stop_token: CancellationToken,
        stop_signal: PipelineStopSignal,
    ) -> Self {
        Self {
            tasks: TaskPool::default(),
            instant_audio_stop: false,
            instant_content: None,
            first_unsent_audio: None,
            health_tx,
            master_clock,
            stop_token,
            stop_signal,
            digital_silence_ms: Arc::new(AtomicU64::new(0)),
            capture_exit: Arc::default(),
        }
    }

    pub fn digital_silence_ms(&self) -> Arc<AtomicU64> {
        self.digital_silence_ms.clone()
    }

    #[cfg(windows)]
    pub(crate) fn screen_capture_at_stop(&self) -> ScreenCaptureAtStop {
        ScreenCaptureAtStop(self.capture_exit.clone())
    }

    pub fn tasks(&mut self) -> &mut TaskPool {
        &mut self.tasks
    }

    pub fn health_tx(&self) -> &HealthSender {
        &self.health_tx
    }

    pub fn master_clock(&self) -> &Arc<MasterClock> {
        &self.master_clock
    }

    pub fn stop_token(&self) -> CancellationToken {
        self.stop_token.clone()
    }

    pub fn stop_signal(&self) -> PipelineStopSignal {
        self.stop_signal.clone()
    }
}

type AudioSourceSetupFn = Box<
    dyn FnOnce(
            mpsc::Sender<AudioFrame>,
            &mut SetupCtx,
        ) -> BoxFuture<'static, anyhow::Result<ErasedAudioSource>>
        + Send,
>;

pub struct OutputPipelineBuilder<TVideo> {
    path: PathBuf,
    video: TVideo,
    instant_audio_stop: bool,
    audio_sources: Vec<AudioSourceSetupFn>,
    timestamps: Timestamps,
    master_clock: Option<Arc<MasterClock>>,
    audio_anchor: AudioAnchor,
    start_gate: Option<RecordingStartGate>,
}

pub struct NoVideo;
pub struct HasVideo<TVideo: VideoSource> {
    config: TVideo::Config,
}

impl<THasVideo> OutputPipelineBuilder<THasVideo> {
    pub fn with_audio_source<TAudio: AudioSource>(
        mut self,
        config: TAudio::Config,
    ) -> OutputPipelineBuilder<THasVideo> {
        self.audio_sources.push(Box::new(move |tx, ctx| {
            TAudio::setup(config, tx, ctx)
                .map(|v| v.map(ErasedAudioSource::new))
                .boxed()
        }));

        self
    }

    pub fn set_timestamps(&mut self, timestamps: Timestamps) {
        self.timestamps = timestamps;
    }

    pub fn with_timestamps(mut self, timestamps: Timestamps) -> Self {
        self.timestamps = timestamps;
        self
    }

    pub fn with_master_clock(mut self, master_clock: Arc<MasterClock>) -> Self {
        self.master_clock = Some(master_clock);
        self
    }

    pub fn set_master_clock(&mut self, master_clock: Arc<MasterClock>) {
        self.master_clock = Some(master_clock);
    }

    /// Anchor the audio track at the pipeline epoch instead of the first
    /// captured frame. See [`AudioAnchor::PipelineEpoch`].
    pub fn with_audio_anchor(mut self, anchor: AudioAnchor) -> Self {
        self.audio_anchor = anchor;
        self
    }

    /// Hold every captured frame until `gate` is armed. See [`RecordingStartGate`].
    pub fn with_start_gate(mut self, gate: Option<RecordingStartGate>) -> Self {
        self.start_gate = gate;
        self
    }
}

impl OutputPipelineBuilder<NoVideo> {
    #[cfg(target_os = "macos")]
    pub(crate) fn with_instant_audio_stop(mut self) -> Self {
        self.instant_audio_stop = true;
        self
    }

    pub fn with_video<TVideo: VideoSource>(
        self,
        config: TVideo::Config,
    ) -> OutputPipelineBuilder<HasVideo<TVideo>> {
        OutputPipelineBuilder::<HasVideo<TVideo>> {
            video: HasVideo { config },
            instant_audio_stop: false,
            path: self.path,
            audio_sources: self.audio_sources,
            timestamps: self.timestamps,
            master_clock: self.master_clock,
            audio_anchor: self.audio_anchor,
            start_gate: self.start_gate,
        }
    }
}

#[derive(Clone)]
pub(crate) struct PipelineBuildScope(Arc<PipelineBuildScopeInner>);

type CaptureCompletion = Shared<BoxFuture<'static, Result<(), String>>>;

struct ScopeError {
    #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
    message: String,
    #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
    uncertain: bool,
}

#[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
#[derive(Debug)]
pub(crate) struct PipelineJoinReport {
    pub quiescent: bool,
    pub error: Option<String>,
}

struct PipelineBuildScopeInner {
    parent: Option<PipelineBuildScope>,
    strict_lifetime: bool,
    wait_for_video_start: bool,
    #[cfg(target_os = "linux")]
    required_source_health: bool,
    #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
    drain: tokio::sync::Mutex<()>,
    cancelled: CancellationToken,
    committed: AtomicBool,
    tokens: std::sync::Mutex<Vec<CancellationToken>>,
    completions: std::sync::Mutex<Vec<CaptureCompletion>>,
    cleanup_errors: std::sync::Mutex<Vec<ScopeError>>,
}

tokio::task_local! {
    static PIPELINE_BUILD_SCOPE: PipelineBuildScope;
}

pub(crate) struct BuildTaskCompletion {
    parent: Option<Box<BuildTaskCompletion>>,
    sender: Option<oneshot::Sender<()>>,
    scope: Option<PipelineBuildScope>,
}

impl Drop for BuildTaskCompletion {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Some(scope) = &self.scope
        {
            scope.record_cleanup_error("Capture setup task panicked during owned work".into());
            if scope.requires_joined_stop() {
                scope.cancel();
            }
        }
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(());
        }
        drop(self.parent.take());
    }
}

impl PipelineBuildScope {
    #[cfg(any(test, windows))]
    pub(crate) fn new() -> Self {
        Self::with_lifetime(false)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn new_macos_segment() -> Self {
        Self::with_lifetime_policy(false, false, false)
    }

    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn new_lifetime() -> Self {
        Self::with_lifetime(true)
    }

    #[cfg(any(test, target_os = "linux", windows))]
    fn with_lifetime(strict_lifetime: bool) -> Self {
        Self::with_lifetime_policy(strict_lifetime, false, true)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn new_studio_lifetime() -> Self {
        Self::with_lifetime_policy(true, true, true)
    }

    #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
    fn with_lifetime_policy(
        strict_lifetime: bool,
        _required_source_health: bool,
        wait_for_video_start: bool,
    ) -> Self {
        Self(Arc::new(PipelineBuildScopeInner {
            parent: None,
            strict_lifetime,
            wait_for_video_start,
            #[cfg(target_os = "linux")]
            required_source_health: _required_source_health,
            drain: tokio::sync::Mutex::new(()),
            cancelled: CancellationToken::new(),
            committed: AtomicBool::new(false),
            tokens: std::sync::Mutex::new(Vec::new()),
            completions: std::sync::Mutex::new(Vec::new()),
            cleanup_errors: std::sync::Mutex::new(Vec::new()),
        }))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn child_transaction(&self) -> Self {
        Self(Arc::new(PipelineBuildScopeInner {
            parent: Some(self.clone()),
            strict_lifetime: self.requires_joined_stop(),
            wait_for_video_start: self.0.wait_for_video_start,
            required_source_health: self.0.required_source_health,
            drain: tokio::sync::Mutex::new(()),
            cancelled: self.cancellation().child_token(),
            committed: AtomicBool::new(false),
            tokens: std::sync::Mutex::new(Vec::new()),
            completions: std::sync::Mutex::new(Vec::new()),
            cleanup_errors: std::sync::Mutex::new(Vec::new()),
        }))
    }

    pub(crate) fn current() -> Option<Self> {
        PIPELINE_BUILD_SCOPE.try_with(Clone::clone).ok()
    }

    pub(crate) async fn run<F: Future>(&self, future: F) -> F::Output {
        PIPELINE_BUILD_SCOPE.scope(self.clone(), future).await
    }

    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.0.cancelled.clone()
    }

    pub(crate) fn register_token(&self, token: CancellationToken) {
        if let Some(parent) = &self.0.parent {
            parent.register_token(token.clone());
        }
        let mut tokens = self.0.tokens.lock().unwrap();
        tokens.retain(|token| !token.is_cancelled());
        if self.0.cancelled.is_cancelled() {
            token.cancel();
        } else if !self.0.committed.load(Ordering::Acquire) {
            tokens.push(token);
        }
    }

    pub(crate) fn task_completion(&self) -> BuildTaskCompletion {
        if self.0.committed.load(Ordering::Acquire) {
            return BuildTaskCompletion {
                parent: self
                    .0
                    .parent
                    .as_ref()
                    .map(|parent| Box::new(parent.task_completion())),
                sender: None,
                scope: None,
            };
        }
        let (sender, receiver) = oneshot::channel();
        self.prune_completed();
        self.0.completions.lock().unwrap().push(
            async move {
                receiver
                    .await
                    .map_err(|_| "Capture work lost its completion acknowledgement".to_string())
            }
            .boxed()
            .shared(),
        );
        BuildTaskCompletion {
            parent: self
                .0
                .parent
                .as_ref()
                .map(|parent| Box::new(parent.task_completion())),
            sender: Some(sender),
            scope: Some(self.clone()),
        }
    }

    pub(crate) fn cancel(&self) {
        let tokens = self.0.tokens.lock().unwrap();
        if self.is_committed() {
            return;
        }
        self.0.cancelled.cancel();
        for token in tokens.iter() {
            token.cancel();
        }
    }

    fn prune_completed(&self) {
        self.0.completions.lock().unwrap().retain(|completion| {
            match completion.clone().now_or_never() {
                None => true,
                Some(Ok(())) => false,
                Some(Err(error)) => {
                    self.record_cleanup_error(error);
                    false
                }
            }
        });
    }

    #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
    pub(crate) async fn cancel_and_join_report(&self) -> PipelineJoinReport {
        self.cancel();
        let _drain = self.0.drain.lock().await;
        loop {
            self.prune_completed();
            let pending = self.0.completions.lock().unwrap().clone();
            if pending.is_empty() {
                break;
            }
            drop(futures::future::join_all(pending).await);
        }
        let errors = self.0.cleanup_errors.lock().unwrap();
        PipelineJoinReport {
            quiescent: !errors.iter().any(|error| error.uncertain),
            error: (!errors.is_empty()).then(|| {
                errors
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            }),
        }
    }

    #[cfg(any(test, target_os = "linux"))]
    pub(crate) async fn cancel_and_join(&self) -> Result<(), String> {
        self.cancel_and_join_report()
            .await
            .error
            .map_or(Ok(()), Err)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn requires_source_health(&self) -> bool {
        self.0.required_source_health
    }

    pub(crate) fn requires_joined_stop(&self) -> bool {
        self.0.strict_lifetime
    }

    #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn commit(&self) -> bool {
        let mut tokens = self.0.tokens.lock().unwrap();
        if self.0.cancelled.is_cancelled() {
            return false;
        }
        self.0.committed.store(true, Ordering::Release);
        tokens.clear();
        self.0.completions.lock().unwrap().clear();
        true
    }

    pub(crate) fn is_committed(&self) -> bool {
        self.0.committed.load(Ordering::Acquire)
    }

    fn record_cleanup_error(&self, error: String) {
        if let Some(parent) = &self.0.parent {
            parent.record_cleanup_error(error.clone());
        }
        if !self.0.committed.load(Ordering::Acquire) {
            self.0.cleanup_errors.lock().unwrap().push(ScopeError {
                #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
                message: error,
                #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
                uncertain: true,
            });
        }
    }

    fn has_recorded_error(&self) -> bool {
        let own_error = !self.0.cleanup_errors.lock().unwrap().is_empty();
        own_error || self.0.parent.as_ref().is_some_and(Self::has_recorded_error)
    }

    pub(crate) fn fail_required(&self, error: String) {
        if self.is_committed()
            && let Some(parent) = &self.0.parent
        {
            parent.fail_required(error);
            return;
        }
        self.record_finalization_error(error);
        self.cancel();
    }

    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn idle_report(&self) -> Option<PipelineJoinReport> {
        self.prune_completed();
        if !self.0.completions.lock().unwrap().is_empty() {
            return None;
        }
        let errors = self.0.cleanup_errors.lock().unwrap();
        Some(PipelineJoinReport {
            quiescent: !errors.iter().any(|error| error.uncertain),
            error: (!errors.is_empty()).then(|| {
                errors
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            }),
        })
    }

    fn record_finalization_error(&self, error: String) {
        if self.is_committed()
            && let Some(parent) = &self.0.parent
        {
            parent.record_finalization_error(error.clone());
        }
        if !self.is_committed() {
            self.0.cleanup_errors.lock().unwrap().push(ScopeError {
                #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
                message: error,
                #[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
                uncertain: !self.requires_joined_stop(),
            });
        }
    }

    pub(crate) fn spawn_cleanup(
        &self,
        future: impl Future<Output = anyhow::Result<()>> + Send + 'static,
    ) {
        let completion = self.task_completion();
        let scope = self.clone();
        drop(tokio::spawn(async move {
            let _completion = completion;
            match std::panic::AssertUnwindSafe(future).catch_unwind().await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => scope.record_cleanup_error(error.to_string()),
                Err(_) => scope.record_cleanup_error("Capture source cleanup panicked".into()),
            }
        }));
    }
}

pub(crate) fn spawn_capture_task<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let scope = PipelineBuildScope::current();
    let completion = scope.as_ref().map(PipelineBuildScope::task_completion);
    tokio::spawn(async move {
        let _completion = completion;
        match scope {
            Some(scope) => scope.run(future).await,
            None => future.await,
        }
    })
}

struct PreparedVideoSource<T: VideoSource> {
    source: Option<T>,
    scope: Option<PipelineBuildScope>,
}

impl<T: VideoSource> PreparedVideoSource<T> {
    fn new(source: T) -> Self {
        Self {
            source: Some(source),
            scope: PipelineBuildScope::current(),
        }
    }

    fn take(&mut self) -> T {
        self.source
            .take()
            .expect("Prepared video source consumed once")
    }
}

impl<T: VideoSource> Drop for PreparedVideoSource<T> {
    fn drop(&mut self) {
        if let Some(scope) = &self.scope
            && let Some(mut source) = self.source.take()
        {
            scope.spawn_cleanup(async move { source.stop().await });
        }
    }
}

#[derive(Default)]
pub struct TaskPool(Vec<(&'static str, JoinHandle<anyhow::Result<()>>)>);

impl TaskPool {
    pub fn spawn<F>(&mut self, name: &'static str, future: F)
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.0.push((
            name,
            spawn_capture_task(
                async move {
                    trace!("Task started");
                    let res = future.await;
                    match &res {
                        Ok(_) => info!("Task finished successfully"),
                        Err(err) => error!("Task failed: {:#}", err),
                    }
                    res
                }
                .instrument(error_span!("", task = name))
                .in_current_span(),
            ),
        ));
    }

    pub fn spawn_thread(
        &mut self,
        name: &'static str,
        cb: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) {
        let span = error_span!("", task = name);
        let (done_tx, done_rx) = oneshot::channel();
        let completion = PipelineBuildScope::current().map(|scope| scope.task_completion());
        std::thread::spawn(move || {
            let _completion = completion;
            let _guard = span.enter();
            trace!("Task started");
            let _ = done_tx.send(cb());
            info!("Task finished");
        });
        self.0.push((
            name,
            tokio::spawn(
                done_rx
                    .map_err(|_| anyhow!("Cancelled"))
                    .map(|v| v.and_then(|v| v)),
            ),
        ));
    }

    #[cfg(all(windows, test))]
    pub(super) async fn join(self) -> anyhow::Result<()> {
        for (_, task) in self.0 {
            task.await??;
        }
        Ok(())
    }
}

#[cfg(any(windows, target_os = "macos", test))]
struct PipelineStartupGuard {
    scope: PipelineBuildScope,
    armed: bool,
}

#[cfg(any(windows, target_os = "macos", test))]
impl Drop for PipelineStartupGuard {
    fn drop(&mut self) {
        if self.armed {
            self.scope.cancel();
            let scope = self.scope.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let report = scope.cancel_and_join_report().await;
                    if let Some(error) = report.error {
                        error!(%error, "Dropped capture startup cleanup failed");
                    }
                });
            }
        }
    }
}

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, thiserror::Error)]
#[error("Capture startup cleanup is unconfirmed: {0}")]
pub(crate) struct PipelineStartupCleanupUnconfirmed(String);

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) async fn finish_pipeline_startup<T>(
    scope: &PipelineBuildScope,
    startup: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let mut guard = PipelineStartupGuard {
        scope: scope.clone(),
        armed: true,
    };
    let result = scope.run(startup).await;
    let pipeline_cancelled = {
        let tokens = scope.0.tokens.lock().unwrap();
        tokens.iter().any(CancellationToken::is_cancelled)
    };
    match result {
        Ok(output) if !pipeline_cancelled && scope.commit() => {
            guard.armed = false;
            Ok(output)
        }
        result => {
            let error = match result {
                Err(error) => error,
                Ok(output) => {
                    drop(output);
                    anyhow!("Capture startup was cancelled")
                }
            };
            let report = scope.cancel_and_join_report().await;
            guard.armed = false;
            match (report.quiescent, report.error) {
                (false, cleanup) => Err(error.context(PipelineStartupCleanupUnconfirmed(
                    cleanup.unwrap_or_default(),
                ))),
                (true, Some(cleanup)) => {
                    Err(error.context(format!("Capture startup cleanup: {cleanup}")))
                }
                (true, None) => Err(error),
            }
        }
    }
}

impl<TVideo: VideoSource> OutputPipelineBuilder<HasVideo<TVideo>> {
    pub async fn build<TMuxer: VideoMuxer<VideoFrame = TVideo::Frame> + AudioMuxer>(
        self,
        muxer_config: TMuxer::Config,
    ) -> anyhow::Result<OutputPipeline> {
        #[cfg(windows)]
        if PipelineBuildScope::current().is_none() {
            let scope = PipelineBuildScope::new();
            return finish_pipeline_startup(&scope, self.build_inner::<TMuxer>(muxer_config)).await;
        }
        self.build_inner::<TMuxer>(muxer_config).await
    }

    async fn build_inner<TMuxer: VideoMuxer<VideoFrame = TVideo::Frame> + AudioMuxer>(
        self,
        muxer_config: TMuxer::Config,
    ) -> anyhow::Result<OutputPipeline> {
        let Self {
            video,
            audio_sources,
            timestamps,
            path,
            master_clock,
            audio_anchor,
            start_gate,
            ..
        } = self;

        let has_audio_sources = !audio_sources.is_empty();

        let build_ctx = BuildCtx::new();
        let master_clock = master_clock
            .unwrap_or_else(|| MasterClock::new(timestamps, AudioMixer::INFO.rate() as u32));
        let mut setup_ctx = SetupCtx::new(
            build_ctx.health_tx.clone(),
            master_clock.clone(),
            build_ctx.stop_token.clone(),
            build_ctx.stop_signal.clone(),
        );

        let (video_source, video_rx) =
            setup_video_source::<TVideo>(video.config, &mut setup_ctx).await?;

        let video_info = video_source.video_info();
        let mut video_source = PreparedVideoSource::new(video_source);
        let (first_tx, first_rx) = oneshot::channel();
        let (first_rx, first_seen) = observe_first_timestamp(first_rx);

        let audio = setup_audio_sources(
            &mut setup_ctx,
            audio_sources,
            build_ctx.stop_token.clone(),
            timestamps,
        )
        .await
        .context("setup_audio_sources")?;

        let muxer = setup_muxer::<TMuxer>(
            muxer_config,
            &path,
            Some(video_info),
            audio.as_ref().map(|v| v.audio_info),
            &build_ctx.pause_flag,
            &mut setup_ctx,
        )
        .await?;

        let shared_pause = SharedWallClockPause::new(build_ctx.pause_flag.clone());
        let video_frame_count = Arc::new(AtomicU64::new(0));
        let video_timestamp_span = Arc::new(VideoTimestampSpan::default());

        let video_start_gate = has_audio_sources.then(VideoStartGate::new);

        let video_started = spawn_video_encoder(
            &mut setup_ctx,
            video_source.take(),
            video_rx,
            first_tx,
            build_ctx.stop_token.clone(),
            muxer.clone(),
            timestamps,
            shared_pause.clone(),
            video_frame_count.clone(),
            video_timestamp_span.clone(),
            master_clock.clone(),
            video_info,
            video_start_gate.clone(),
            start_gate.clone(),
        );

        let audio_gap_summary = Arc::new(OnceLock::new());
        let digital_silence_ms = setup_ctx.digital_silence_ms();
        let capture_exit = setup_ctx.capture_exit.clone();

        finish_build(
            setup_ctx,
            audio,
            build_ctx.stop_token.clone(),
            muxer,
            timestamps,
            build_ctx.done_tx,
            None,
            &path,
            shared_pause.clone(),
            true,
            video_start_gate,
            start_gate,
            build_ctx.stop_signal,
            audio_gap_summary.clone(),
            audio_anchor,
        )
        .await?;

        if let Some(started) = video_started {
            started
                .await
                .context("Video source startup acknowledgement was lost")?
                .map_err(anyhow::Error::msg)?;
        }

        Ok(OutputPipeline {
            joined_stop: PipelineBuildScope::current()
                .is_some_and(|scope| scope.requires_joined_stop()),
            path,
            first_timestamp_rx: first_rx,
            first_timestamp: first_seen,
            video_info: Some(video_info),
            stop_token: Some(build_ctx.stop_token.clone().drop_guard()),
            done_fut: build_ctx.done_rx,
            shared_pause,
            cancel_token: build_ctx.stop_token,
            video_frame_count,
            video_timestamp_span,
            health_rx: Some(build_ctx.health_rx),
            audio_gap_summary,
            digital_silence_ms,
            capture_exit,
        })
    }
}

impl OutputPipelineBuilder<NoVideo> {
    pub async fn build<TMuxer: AudioMuxer>(
        self,
        muxer_config: TMuxer::Config,
    ) -> anyhow::Result<OutputPipeline> {
        let Self {
            audio_sources,
            timestamps,
            path,
            master_clock,
            audio_anchor,
            start_gate,
            ..
        } = self;

        if audio_sources.is_empty() {
            return Err(anyhow!("Invariant: No audio sources"));
        }

        let build_ctx = BuildCtx::new();
        let master_clock = master_clock
            .unwrap_or_else(|| MasterClock::new(timestamps, AudioMixer::INFO.rate() as u32));
        let mut setup_ctx = SetupCtx::new(
            build_ctx.health_tx.clone(),
            master_clock.clone(),
            build_ctx.stop_token.clone(),
            build_ctx.stop_signal.clone(),
        );
        setup_ctx.instant_audio_stop = self.instant_audio_stop;
        if self.instant_audio_stop {
            setup_ctx.instant_content = path.parent().map(Path::to_owned);
        }

        let (first_tx, first_rx) = oneshot::channel();
        let (first_rx, first_seen) = observe_first_timestamp(first_rx);

        let audio = setup_audio_sources(
            &mut setup_ctx,
            audio_sources,
            build_ctx.stop_token.clone(),
            timestamps,
        )
        .await
        .context("setup_audio_sources")?;

        let muxer = setup_muxer::<TMuxer>(
            muxer_config,
            &path,
            None,
            audio.as_ref().map(|v| v.audio_info),
            &build_ctx.pause_flag,
            &mut setup_ctx,
        )
        .await?;

        let shared_pause = SharedWallClockPause::new(build_ctx.pause_flag.clone());
        let audio_gap_summary = Arc::new(OnceLock::new());
        let digital_silence_ms = setup_ctx.digital_silence_ms();
        let capture_exit = setup_ctx.capture_exit.clone();

        finish_build(
            setup_ctx,
            audio,
            build_ctx.stop_token.clone(),
            muxer,
            timestamps,
            build_ctx.done_tx,
            Some(first_tx),
            &path,
            shared_pause.clone(),
            false,
            None,
            start_gate,
            build_ctx.stop_signal,
            audio_gap_summary.clone(),
            audio_anchor,
        )
        .await?;

        Ok(OutputPipeline {
            joined_stop: PipelineBuildScope::current()
                .is_some_and(|scope| scope.requires_joined_stop()),
            path,
            first_timestamp_rx: first_rx,
            first_timestamp: first_seen,
            stop_token: Some(build_ctx.stop_token.clone().drop_guard()),
            video_info: None,
            done_fut: build_ctx.done_rx,
            shared_pause,
            cancel_token: build_ctx.stop_token,
            video_frame_count: Arc::new(AtomicU64::new(0)),
            video_timestamp_span: Arc::new(VideoTimestampSpan::default()),
            health_rx: Some(build_ctx.health_rx),
            audio_gap_summary,
            digital_silence_ms,
            capture_exit,
        })
    }
}

struct BuildCtx {
    stop_token: CancellationToken,
    done_tx: oneshot::Sender<anyhow::Result<()>>,
    done_rx: DoneFut,
    pause_flag: Arc<AtomicBool>,
    health_tx: HealthSender,
    health_rx: HealthReceiver,
    stop_signal: PipelineStopSignal,
}

impl BuildCtx {
    pub fn new() -> Self {
        let stop_token = CancellationToken::new();
        if let Some(scope) = PipelineBuildScope::current() {
            scope.register_token(stop_token.clone());
        }

        let (done_tx, done_rx) = oneshot::channel();
        let (health_tx, health_rx) = new_health_channel();
        let stop_signal = PipelineStopSignal::default();

        Self {
            stop_token,
            done_tx,
            done_rx: done_rx
                .map(|v| {
                    v.map_err(anyhow::Error::from)
                        .and_then(|v| v)
                        .map_err(|e| PipelineDoneError(Arc::new(e)))
                })
                .boxed()
                .shared(),
            pause_flag: Arc::new(AtomicBool::new(false)),
            health_tx,
            health_rx,
            stop_signal,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_build(
    mut setup_ctx: SetupCtx,
    audio: Option<PreparedAudioSources>,
    stop_token: CancellationToken,
    muxer: Arc<Mutex<impl AudioMuxer>>,
    timestamps: Timestamps,
    done_tx: oneshot::Sender<anyhow::Result<()>>,
    first_tx: Option<oneshot::Sender<Timestamp>>,
    path: &Path,
    shared_pause: SharedWallClockPause,
    has_video: bool,
    video_start_gate: Option<VideoStartGate>,
    start_gate: Option<RecordingStartGate>,
    stop_signal: PipelineStopSignal,
    gap_summary_slot: Arc<OnceLock<AudioGapSummary>>,
    audio_anchor: AudioAnchor,
) -> anyhow::Result<()> {
    if let Some(audio) = audio {
        audio.configure(
            &mut setup_ctx,
            muxer.clone(),
            stop_token.clone(),
            timestamps,
            first_tx,
            shared_pause,
            has_video,
            video_start_gate,
            start_gate,
            gap_summary_slot,
            audio_anchor,
        );
    }

    #[cfg(debug_assertions)]
    if has_video {
        inject_debug_pipeline_failure(&mut setup_ctx, stop_token.clone());
    }

    let scope = PipelineBuildScope::current();
    let completion = scope.as_ref().map(PipelineBuildScope::task_completion);
    let drain_owned_tasks = scope.is_some();
    let task_scope = scope.clone();
    let capture_exit = setup_ctx.capture_exit.clone();
    tokio::spawn(async move {
        let _completion = completion;
        async move {
            let (task_names, task_handles): (Vec<_>, Vec<_>) =
                setup_ctx.tasks.0.into_iter().unzip();

            let mut futures = FuturesUnordered::from_iter(
                task_handles
                    .into_iter()
                    .zip(task_names)
                    .map(|(f, n)| f.map(move |r| (r, n))),
            );

            let mut first_error = None;
            let mut unowned_drain_deadline = None;
            loop {
                let next = match unowned_drain_deadline {
                    Some(deadline) => {
                        match tokio::time::timeout_at(deadline, futures.next()).await {
                            Ok(next) => next,
                            Err(_) => break,
                        }
                    }
                    None => futures.next().await,
                };
                let Some((result, name)) = next else {
                    return (first_error.map_or(Ok(()), Err), true);
                };
                let error = match result {
                    Err(_) => Some(anyhow::anyhow!("Task {name} failed unexpectedly")),
                    Ok(Err(error)) => Some(task_failure(name, &error)),
                    Ok(Ok(())) => None,
                };
                if let Some(error) = error {
                    stop_token.cancel();
                    if let Some(scope) = &task_scope
                        && scope.requires_joined_stop()
                    {
                        scope.fail_required(format!("Required pipeline task failed: {error:#}"));
                    }
                    if !drain_owned_tasks && !STOP_CONFIRMED_BY_JOINED_TASKS {
                        return (Err(error), false);
                    }
                    if first_error.is_none() {
                        if !drain_owned_tasks {
                            unowned_drain_deadline =
                                Some(tokio::time::Instant::now() + UNOWNED_TASK_DRAIN_TIMEOUT);
                        }
                        first_error = Some(error);
                    }
                }
            }

            (first_error.map_or(Ok(()), Err), false)
        }
        .then(async move |(res, tasks_exited)| {
            let muxer = muxer.lock_owned().await;
            #[cfg(target_os = "macos")]
            let muxer = {
                let mut muxer = muxer;
                if tasks_exited
                    && res.is_ok()
                    && !capture_exit.source_stop_failed.load(Ordering::Acquire)
                    && let Some(finish) = capture_exit.instant_video.get()
                {
                    muxer.set_instant_video_finish(finish.clone());
                }
                muxer
            };
            let muxer_res = match &scope {
                Some(scope) if scope.requires_joined_stop() => {
                    finish_muxer_owned(muxer, timestamps.instant().elapsed(), scope).await
                }
                _ => finish_muxer(muxer, timestamps.instant().elapsed()).await,
            };
            if let Some(scope) = &scope {
                match &muxer_res {
                    Err(error) | Ok(Err(error)) => {
                        scope.record_finalization_error(format!("Muxer cleanup failed: {error:#}"))
                    }
                    Ok(Ok(())) => {}
                }
            }

            capture_exit.joined.store(
                tasks_exited
                    && !capture_exit.source_stop_failed.load(Ordering::Acquire)
                    && !muxer_work_may_run(&muxer_res),
                Ordering::Release,
            );
            let _ = done_tx.send(resolve_pipeline_completion(res, muxer_res, &stop_signal));
        })
        .await
    });

    info!("Built pipeline for output {}", path.display());

    Ok(())
}

/// After a task fails, a pipeline without a build scope waits this long for
/// its other tasks: past the video source's own 5s stop deadline.
const UNOWNED_TASK_DRAIN_TIMEOUT: Duration = Duration::from_secs(6);

const PIPELINE_STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// The instant a Windows Studio recording was asked to stop. It is marked
/// once, before the stop reaches the pipelines, and the pipelines built for
/// the recording keep nothing captured after it: video frames more than one
/// frame interval after it, and audio past [`STOP_CUT_AUDIO_TOLERANCE`], are
/// not written. A stop that reaches the pipelines late therefore cannot add
/// what was on screen or heard after the request, and what is on disk (and
/// recovered after a crash) ends at the request too.
#[cfg(windows)]
#[derive(Clone, Debug, Default)]
pub struct StopCut(Arc<OnceLock<Instant>>);

/// How far audio may run past a stop request: one audio buffer.
#[cfg(windows)]
pub(crate) const STOP_CUT_AUDIO_TOLERANCE: Duration = Duration::from_millis(20);

#[cfg(windows)]
tokio::task_local! {
    static STOP_CUT: StopCut;
}

#[cfg(windows)]
impl StopCut {
    /// Marks the stop request now. Only the first call counts.
    pub fn mark(&self) -> bool {
        self.0.set(Instant::now()).is_ok()
    }

    pub fn instant(&self) -> Option<Instant> {
        self.0.get().copied()
    }

    /// Whether something captured at `at` is more than `tolerance` past the
    /// stop request.
    pub(crate) fn excludes(&self, at: Instant, tolerance: Duration) -> bool {
        self.instant().is_some_and(|cut| at > cut + tolerance)
    }

    /// `stop`, or the stop request plus `tolerance` if that is earlier.
    pub(crate) fn limit(&self, stop: Instant, tolerance: Duration) -> Instant {
        self.instant().map_or(stop, |cut| stop.min(cut + tolerance))
    }

    /// Runs a pipeline build with this cut applying to every pipeline it
    /// builds.
    pub(crate) async fn scope<F: Future>(self, future: F) -> F::Output {
        STOP_CUT.scope(self, future).await
    }

    /// The cut of the pipeline build running on this task, if any.
    pub(crate) fn current() -> Option<Self> {
        STOP_CUT.try_with(Clone::clone).ok()
    }
}

/// A muxer whose subprocess was not reaped, or whose encoder or writer thread
/// did not finish, may still be working, so its pipeline has not fully exited.
fn muxer_work_may_run(muxer_result: &anyhow::Result<anyhow::Result<()>>) -> bool {
    let error = match muxer_result {
        Err(error) | Ok(Err(error)) => error,
        Ok(Ok(())) => return false,
    };
    error.chain().any(|cause| {
        #[cfg(any(test, target_os = "macos", windows))]
        if cause.is::<BlockingThreadStillRunning>() {
            return true;
        }
        cap_enc_ffmpeg::StorageStalled::is_in(cause)
            || cause
                .downcast_ref::<super::oop_muxer::MuxerSubprocessFinishError>()
                .is_some_and(|error| !error.child_reaped())
    })
}

/// Debug builds only: `CAP_RECORDING_FAIL_PIPELINE_AFTER_MS=<ms>` fails every
/// video pipeline that runs that long, the way a failed encoder or capture
/// task would. The real-app tests use it to drive Stop after a failure.
#[cfg(debug_assertions)]
fn inject_debug_pipeline_failure(setup_ctx: &mut SetupCtx, stop_token: CancellationToken) {
    let Some(after) = std::env::var("CAP_RECORDING_FAIL_PIPELINE_AFTER_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .map(Duration::from_millis)
    else {
        return;
    };
    setup_ctx
        .tasks()
        .spawn("debug-injected-failure", async move {
            tokio::select! {
                _ = stop_token.cancelled() => Ok(()),
                _ = tokio::time::sleep(after) => Err(anyhow!("Injected pipeline failure")),
            }
        });
}

async fn finish_muxer_owned(
    muxer: futures::lock::OwnedMutexGuard<impl Muxer>,
    timestamp: Duration,
    scope: &PipelineBuildScope,
) -> anyhow::Result<anyhow::Result<()>> {
    let completion = scope.task_completion();
    tokio::task::spawn_blocking(move || {
        let _completion = completion;
        let mut owned_muxer = muxer;
        owned_muxer.finish(timestamp)
    })
    .await
    .context("Muxer finalization task failed")?
}

async fn finish_muxer(
    mut muxer: futures::lock::OwnedMutexGuard<impl Muxer>,
    timestamp: Duration,
) -> anyhow::Result<anyhow::Result<()>> {
    // Encoder joins and trailer writes can stall other tracks' stop and timestamp tasks.
    tokio::task::spawn_blocking(move || muxer.finish(timestamp))
        .await
        .context("Muxer finalization task failed")?
}

fn resolve_pipeline_completion(
    task_result: anyhow::Result<()>,
    muxer_result: anyhow::Result<anyhow::Result<()>>,
    stop_signal: &PipelineStopSignal,
) -> anyhow::Result<()> {
    match (task_result, muxer_result) {
        (Err(error), _) | (_, Err(error)) => Err(error),
        (_, Ok(Ok(()))) if stop_signal.user_stopped() => Ok(()),
        (_, Ok(Ok(()))) => Ok(()),
        (_, Ok(Err(error))) => {
            let message = format!("Muxer finish failed: {error:#}");
            Err(error.context(message))
        }
    }
}

async fn setup_video_source<TVideo: VideoSource>(
    video_config: TVideo::Config,
    setup_ctx: &mut SetupCtx,
) -> anyhow::Result<(TVideo, mpsc::Receiver<TVideo::Frame>)> {
    let capacity = get_video_source_channel_capacity();
    let (video_tx, video_rx) = mpsc::channel(capacity);
    let video_source = TVideo::setup(video_config, video_tx, setup_ctx).await?;

    Ok((video_source, video_rx))
}

async fn setup_muxer<TMuxer: Muxer>(
    muxer_config: TMuxer::Config,
    path: &Path,
    video_info: Option<VideoInfo>,
    audio_info: Option<AudioInfo>,
    pause_flag: &Arc<AtomicBool>,
    setup_ctx: &mut SetupCtx,
) -> Result<Arc<Mutex<TMuxer>>, anyhow::Error> {
    let mut muxer = TMuxer::setup(
        muxer_config,
        path.to_path_buf(),
        video_info,
        audio_info,
        pause_flag.clone(),
        &mut setup_ctx.tasks,
    )
    .await?;

    muxer.set_health_sender(setup_ctx.health_tx().clone());

    Ok(Arc::new(Mutex::new(muxer)))
}

fn estimate_video_frame_duration_ns(video_info: &VideoInfo) -> u64 {
    let fps = video_info.fps();
    if fps == 0 {
        return 33_333_333;
    }
    1_000_000_000 / fps as u64
}

fn static_video_tail_timestamp(
    last_timestamp: Duration,
    stopped_at: Duration,
    frame_duration: Duration,
) -> Option<Duration> {
    let final_timestamp = stopped_at.saturating_sub(frame_duration);
    (final_timestamp > last_timestamp.saturating_add(frame_duration)).then_some(final_timestamp)
}

/// Span of the video timestamps actually sent to the muxer, used to report
/// the real encoded media duration. Capture is VFR (static screens, dropped
/// frames), so `frame_count / fps` under-reports the duration by the length
/// of every gap.
#[derive(Debug)]
pub struct VideoTimestampSpan {
    #[cfg(test)]
    drain_started: tokio::sync::Notify,
    first_ns: AtomicU64,
    last_ns: AtomicU64,
    #[cfg(windows)]
    capture_end_ns: AtomicU64,
}

impl Default for VideoTimestampSpan {
    fn default() -> Self {
        Self {
            #[cfg(test)]
            drain_started: tokio::sync::Notify::new(),
            first_ns: AtomicU64::new(u64::MAX),
            last_ns: AtomicU64::new(0),
            #[cfg(windows)]
            capture_end_ns: AtomicU64::new(u64::MAX),
        }
    }
}

impl VideoTimestampSpan {
    fn record(&self, timestamp: Duration) {
        let ns = timestamp.as_nanos().min(u64::MAX as u128) as u64;
        self.first_ns.fetch_min(ns, Ordering::AcqRel);
        self.last_ns.fetch_max(ns, Ordering::AcqRel);
    }

    pub fn get(&self) -> Option<(Duration, Duration)> {
        let first = self.first_ns.load(Ordering::Acquire);
        if first == u64::MAX {
            return None;
        }
        let last = self.last_ns.load(Ordering::Acquire).max(first);
        Some((Duration::from_nanos(first), Duration::from_nanos(last)))
    }

    /// Called once when the source has delivered its last frame, before stop
    /// adds frames of its own.
    #[cfg(windows)]
    fn mark_capture_end(&self) {
        if let Some((_, last)) = self.get() {
            self.capture_end_ns
                .store(last.as_nanos() as u64, Ordering::Release);
        }
    }

    /// How far into the video the source's last frame is.
    #[cfg(windows)]
    fn capture_end(&self) -> Option<Duration> {
        let (first, _) = self.get()?;
        let end = self.capture_end_ns.load(Ordering::Acquire);
        (end != u64::MAX).then(|| Duration::from_nanos(end).saturating_sub(first))
    }
}

const VIDEO_START_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

#[allow(clippy::too_many_arguments)]
fn spawn_video_encoder<TMutex: VideoMuxer<VideoFrame = TVideo::Frame>, TVideo: VideoSource>(
    setup_ctx: &mut SetupCtx,
    mut video_source: TVideo,
    mut video_rx: mpsc::Receiver<TVideo::Frame>,
    first_tx: oneshot::Sender<Timestamp>,
    stop_token: CancellationToken,
    muxer: Arc<Mutex<TMutex>>,
    timestamps: Timestamps,
    shared_pause: SharedWallClockPause,
    frame_counter: Arc<AtomicU64>,
    timestamp_span: Arc<VideoTimestampSpan>,
    master_clock: Arc<MasterClock>,
    video_info: VideoInfo,
    video_start_gate: Option<VideoStartGate>,
    start_gate: Option<RecordingStartGate>,
) -> Option<oneshot::Receiver<Result<(), String>>> {
    let frame_duration_ns = estimate_video_frame_duration_ns(&video_info);
    #[cfg(windows)]
    let stop_cut = StopCut::current();
    let (start_tx, started) =
        if PipelineBuildScope::current().is_some_and(|scope| scope.0.wait_for_video_start) {
            let (sender, receiver) = oneshot::channel();
            (Some(sender), Some(receiver))
        } else {
            (None, None)
        };
    let capture_exit = setup_ctx.capture_exit.clone();
    setup_ctx.tasks().spawn("capture-video", {
        let stop_token = stop_token.clone();
        let scope = PipelineBuildScope::current();
        async move {
            let started = if scope.is_some() {
                let mut start = video_source.start();
                let finished = tokio::select! {
                    biased;
                    _ = stop_token.cancelled() => None,
                    result = &mut start => Some(result),
                };
                match finished {
                    Some(result) => result,
                    // A Pause or Stop right after Resume reaches a committed segment
                    // whose source is still starting. Reporting that as a setup
                    // failure left Studio unable to stop or quit.
                    None if scope.as_ref().is_some_and(PipelineBuildScope::is_committed) => {
                        tokio::time::timeout(VIDEO_START_SETTLE_TIMEOUT, start)
                            .await
                            .unwrap_or_else(|_| {
                                Err(anyhow!(
                                    "Capture source did not finish starting within {}s of Stop",
                                    VIDEO_START_SETTLE_TIMEOUT.as_secs()
                                ))
                            })
                    }
                    None => Err(anyhow!("Capture setup cancelled")),
                }
            } else {
                video_source.start().await
            };
            if let Some(sender) = start_tx {
                let _ = sender.send(started.as_ref().map(|_| ()).map_err(ToString::to_string));
            }
            if started.is_ok() {
                stop_token.cancelled().await;
            } else if scope.is_none() {
                return started;
            }

            if let Some(scope) = &scope
                && !scope.is_committed()
            {
                if let Err(error) = video_source.stop().await {
                    scope.record_cleanup_error(error.to_string());
                }
            } else {
                #[cfg(windows)]
                {
                    let stopped = tokio::time::timeout(Duration::from_secs(5), video_source.stop())
                        .await
                        .map_err(|_| {
                            anyhow!("Windows video source shutdown is unconfirmed after 5s")
                        })
                        .and_then(|result| result);
                    if stopped.is_err() {
                        capture_exit
                            .source_stop_failed
                            .store(true, Ordering::Release);
                    }
                    started?;
                    return stopped;
                }
                #[cfg(not(windows))]
                match tokio::time::timeout(Duration::from_secs(5), video_source.stop()).await {
                    Ok(Err(error)) => {
                        capture_exit
                            .source_stop_failed
                            .store(true, Ordering::Release);
                        error!("Video source stop failed: {error:#}");
                    }
                    Err(_) => {
                        capture_exit
                            .source_stop_failed
                            .store(true, Ordering::Release);
                        error!("Video source stop timed out after 5s, proceeding with shutdown");
                    }
                    Ok(Ok(())) => {}
                }
            }

            started
        }
    });

    #[cfg(target_os = "macos")]
    let mux_exit = setup_ctx.capture_exit.clone();
    #[cfg(any(windows, target_os = "macos", test))]
    let instant_origin = InstantScreenOrigin::current();
    #[cfg(windows)]
    let remap_video_timestamp = video_clock();
    setup_ctx.tasks().spawn("mux-video", async move {
        use futures::StreamExt;

        let mut first_tx = Some(first_tx);
        let mut frame_count = 0u64;
        let mut anomaly_tracker = TimestampAnomalyTracker::new("video");
        let mut drift_tracker = VideoDriftTracker::new();
        let source_clock = SourceClockState::new("video");
        #[cfg(target_os = "macos")]
        let source_clock = source_clock.detecting_skipped_frames();
        let mut source_clock = source_clock;
        let mut dropped_during_pause: u64 = 0;
        let mut last_frame = None;
        let mut first_frame_offset = None;
        let mut start_gate = start_gate;
        let mut held_before_start: u64 = 0;
        // Screen capture only delivers on change, so a static screen may never
        // produce a frame after the arm point. The last frame captured before it
        // is kept and released, stamped at the arm point, once no fresh frame has
        // followed the arm within a frame interval.
        let mut held_frame: Option<TVideo::Frame> = None;
        let mut held_frame_origin = None;
        let mut wall_clock_origin = timestamps.instant();
        // Set when the start gate starts the video where the audio starts:
        // the arm point, or the pipeline epoch if the gate was armed before it
        // (see `RecordingStartGate::video_origin_lead`). Capture times flow
        // through clock remapping and drift tracking unchanged; only the
        // muxed timeline is offset.
        let mut origin_lead: Option<(Instant, Duration)> = None;

        let res = stop_token
            .run_until_cancelled(async {
                loop {
                    let mut waited_for_frame = true;
                    let (frame, released_at_arm) = if let Some(gate) = &start_gate
                        && held_frame.is_some()
                    {
                        tokio::select! {
                            next = video_rx.next() => match next {
                                Some(frame) => (frame, false),
                                None => break,
                            },
                            _ = tokio::time::sleep(STATIC_SOURCE_RELEASE_POLL) => {
                                let static_since_arm = gate.armed_instant().is_some_and(|armed| {
                                    armed.elapsed() >= STATIC_SOURCE_RELEASE_DELAY
                                });
                                if !static_since_arm {
                                    continue;
                                }
                                (held_frame.take().expect("held frame presence checked"), true)
                            }
                        }
                    } else {
                        let (next, waited) = next_frame(&mut video_rx).await;
                        waited_for_frame = waited;
                        match next {
                            Some(frame) => (frame, false),
                            None => break,
                        }
                    };
                    let pause_state = shared_pause.check_with_resume();
                    let (is_paused, total_pause_duration, _) = pause_state;

                    if is_paused {
                        dropped_during_pause += 1;
                        continue;
                    }

                    let mut timestamp = frame.timestamp();
                    if held_frame_origin.is_some_and(|origin| timestamp.checked_duration_since(origin).is_none()) {
                        continue;
                    }

                    #[cfg(windows)]
                    if stop_cut.as_ref().is_some_and(|cut| {
                        cut.excludes(
                            timestamps.instant() + timestamp.duration_since(timestamps),
                            Duration::from_nanos(frame_duration_ns),
                        )
                    }) {
                        continue;
                    }

                    if let Some(gate) = &start_gate {
                        if released_at_arm {
                            let armed = gate.armed_at().expect("released only once armed");
                            held_frame_origin = Some(armed);
                            timestamp = Timestamp::Instant(armed.instant());
                            info!(
                                held_frames = held_before_start,
                                "Start gate released the frame on screen at the arm point"
                            );
                        } else if !gate.admits_video(timestamp) {
                            held_before_start += 1;
                            held_frame = Some(frame);
                            continue;
                        } else {
                            info!(
                                held_frames = held_before_start,
                                admitted_after_arm_ms =
                                    gate.offset_secs(timestamp).unwrap_or_default() * 1000.0,
                                "Start gate admitted first video frame"
                            );
                            let origin = audio_epoch(timestamps, Some(gate));
                            origin_lead = gate
                                .video_origin_lead(timestamp, origin)
                                .map(|lead| (origin.instant(), lead));
                        }
                        wall_clock_origin = gate
                            .armed_instant()
                            .unwrap_or(timestamps.instant());
                        start_gate = None;
                        held_frame = None;
                    }

                    frame_count += 1;

                    let is_first_frame = first_tx.is_some();
                    if let Some(first_tx) = first_tx.take() {
                        let _ = first_tx.send(
                            origin_lead.map_or(timestamp, |(armed, _)| Timestamp::Instant(armed)),
                        );
                    }

                    let remap =
                        remap_video_timestamp(&mut source_clock, &master_clock, timestamp, frame_duration_ns);
                    if released_at_arm {
                        // The held picture starts the timeline, but its synthetic stamp
                        // must not set the cadence of the first real captures.
                        source_clock.reset();
                    }
                    if matches!(remap.outcome, SourceClockOutcome::HardReset) {
                        warn!(
                            source = "video",
                            hard_resets = source_clock.hard_reset_count(),
                            "Master clock hard reset for video source (>2s jump)"
                        );
                        anomaly_tracker = TimestampAnomalyTracker::new("video");
                    }

                    #[cfg(any(windows, target_os = "macos", test))]
                    if is_first_frame && let Some(origin) = &instant_origin {
                        let _ = origin.remapped.set(remap.duration());
                    }

                    if is_first_frame && let Some(gate) = &video_start_gate {
                        gate.publish(lead_back(remap.master_ns, origin_lead));
                        debug!(
                            video_start_ns = remap.master_ns,
                            "Published video start timestamp to encoder-pair gate"
                        );
                    }

                    // Excise accumulated pause time from the content timeline
                    // before anomaly tracking. Audio already excises pauses
                    // (paused frames are dropped and sample counting carries
                    // on), and wall_clock_elapsed below subtracts pauses too;
                    // leaving the pause in the video timestamps would make a
                    // resume look like a wall-clock-confirmed capture gap and
                    // poison the drift anchor with pause-inflated time.
                    let remapped_ts = Timestamp::Instant(
                        timestamps.instant()
                            + remap.duration().saturating_sub(total_pause_duration),
                    );

                    let wall_clock_elapsed = wall_clock_origin
                        .elapsed()
                        .saturating_sub(total_pause_duration);

                    let raw_duration = match anomaly_tracker.process_timestamp(remapped_ts, timestamps, wall_clock_elapsed) {
                        Ok(d) => d,
                        Err(TimestampAnomalyError::TooManyConsecutiveAnomalies { count }) => {
                            return Err(anyhow!(
                                "Video stream timestamp anomaly: {} consecutive anomalies exceeded threshold",
                                count
                            ));
                        }
                    };

                    if first_frame_offset.is_none() {
                        first_frame_offset = Some(
                            remap
                                .duration()
                                .saturating_sub(total_pause_duration)
                                .saturating_sub(origin_lead.map_or(Duration::ZERO, |(_, lead)| lead)),
                        );
                    }

                    let resynced = anomaly_tracker.take_resync_flag();
                    if resynced {
                        info!(
                            raw_duration_ms = raw_duration.as_millis(),
                            "Timeline resync detected (anomaly collapsed jump); wall-clock anchor covers the gap"
                        );
                    }
                    drift_tracker.prepare_video_anchor(&source_clock, total_pause_duration);
                    drift_tracker.waited_for_frame(waited_for_frame);
                    #[cfg(target_os = "macos")]
                    {
                        drift_tracker.screen_callback_age = SharedWallClockPause::screen_callback_age(
                                frame.screen_callback_age(),
                                timestamp,
                                timestamps,
                                total_pause_duration,
                                pause_state.2,
                            );
                    }
                    let duration = calculate_video_timestamp(
                        &mut drift_tracker,
                        timestamp,
                        raw_duration,
                        capture_elapsed(remap.raw_ns, total_pause_duration),
                        wall_clock_elapsed,
                        resynced || matches!(remap.outcome, SourceClockOutcome::HardReset),
                    );
                    let duration = shift_from_origin(duration, is_first_frame, origin_lead);
                    #[cfg(windows)]
                    if placed_after_stop_cut(
                        stop_cut.as_ref(),
                        timestamps,
                        total_pause_duration,
                        first_frame_offset,
                        duration,
                        Duration::from_nanos(frame_duration_ns),
                    ) {
                        continue;
                    }
                    if frame_count.is_multiple_of(300) {
                        let drift_ratio = if raw_duration.as_secs_f64() > 0.0 {
                            wall_clock_elapsed.as_secs_f64() / raw_duration.as_secs_f64()
                        } else {
                            1.0
                        };
                        debug!(
                            frame_count,
                            wall_clock_secs = wall_clock_elapsed.as_secs_f64(),
                            camera_secs = raw_duration.as_secs_f64(),
                            corrected_secs = duration.as_secs_f64(),
                            drift_ratio,
                            baseline_offset = drift_tracker.baseline_offset_secs(),
                            total_pause_ms = total_pause_duration.as_millis(),
                            "Video drift correction status"
                        );
                    }

                    let duplicate = frame.duplicate();
                    if let Err(e) = muxer.lock().await.send_video_frame(frame, duration) {
                        return Err(video_mux_send_error(frame_count, e));
                    }
                    timestamp_span.record(duration);
                    last_frame = duplicate;
                }

                info!("mux-video stream ended (rx closed)");
                Ok::<(), anyhow::Error>(())
            })
            .await;

        // A frame channel that closes once a stop is requested ends the track as a requested stop,
        // except on Linux, which has no stop cut to keep a lagging mux from stamping that tail past Stop.
        let was_cancelled = res.is_none()
            || (cfg!(not(target_os = "linux"))
                && matches!(res, Some(Ok(())))
                && stop_token.is_cancelled());
        let stop_instant = Instant::now();
        // A still screen is extended to Stop, or to the stop request when Stop
        // reached the pipeline after it.
        #[cfg(windows)]
        let stop_instant = stop_cut.as_ref().map_or(stop_instant, |cut| {
            cut.limit(stop_instant, Duration::from_nanos(frame_duration_ns))
        });
        let stopped_at = stop_instant
            .saturating_duration_since(timestamps.instant())
            .saturating_sub(shared_pause.total_pause_duration());

        if was_cancelled {
            #[cfg(test)]
            timestamp_span.drain_started.notify_one();
            info!("mux-video cancelled, draining remaining frames from channel");
            let drain_start = std::time::Instant::now();
            let drain_timeout = Duration::from_secs(2);
            let drain_deadline = tokio::time::Instant::now() + drain_timeout;
            let max_drain_frames = 500u64;
            let mut drained = 0u64;
            let mut skipped = 0u64;

            let mut hit_limit = false;
            loop {
                if drained >= max_drain_frames {
                    hit_limit = true;
                    break;
                }

                match tokio::time::timeout_at(drain_deadline, video_rx.next()).await {
                    Ok(Some(frame)) => {
                        let timestamp = frame.timestamp();
                        if held_frame_origin.is_some_and(|origin| timestamp.checked_duration_since(origin).is_none()) {
                            continue;
                        }
                        #[cfg(windows)]
                        if stop_cut.as_ref().is_some_and(|cut| {
                            cut.excludes(
                                timestamps.instant() + timestamp.duration_since(timestamps),
                                Duration::from_nanos(frame_duration_ns),
                            )
                        }) {
                            continue;
                        }
                        if let Some(gate) = &start_gate {
                            if !gate.admits_video(timestamp) {
                                continue;
                            }
                            let origin = audio_epoch(timestamps, Some(gate));
                            origin_lead = gate
                                .video_origin_lead(timestamp, origin)
                                .map(|lead| (origin.instant(), lead));
                            wall_clock_origin = gate
                                .armed_instant()
                                .unwrap_or(timestamps.instant());
                            start_gate = None;
                        }
                        frame_count += 1;
                        drained += 1;

                        let is_first_frame = first_tx.is_some();
                        if let Some(first_tx) = first_tx.take() {
                            let _ = first_tx.send(
                                origin_lead
                                    .map_or(timestamp, |(armed, _)| Timestamp::Instant(armed)),
                            );
                        }

                        let remap =
                            remap_video_timestamp(&mut source_clock, &master_clock, timestamp, frame_duration_ns);
                        if matches!(remap.outcome, SourceClockOutcome::HardReset) {
                            anomaly_tracker = TimestampAnomalyTracker::new("video");
                        }

                        #[cfg(any(windows, target_os = "macos", test))]
                        if is_first_frame && let Some(origin) = &instant_origin {
                            let _ = origin.remapped.set(remap.duration());
                        }

                        if is_first_frame && let Some(gate) = &video_start_gate {
                            gate.publish(lead_back(remap.master_ns, origin_lead));
                            debug!(
                                video_start_ns = remap.master_ns,
                                "Published video start timestamp to encoder-pair gate (drain path)"
                            );
                        }
                        // Excise pauses exactly like the main loop above, so
                        // drained tail frames stay on the same content timeline.
                        let remapped_ts = Timestamp::Instant(
                            timestamps.instant()
                                + remap
                                    .duration()
                                    .saturating_sub(shared_pause.total_pause_duration()),
                        );

                        let wall_clock_elapsed = wall_clock_origin
                            .elapsed()
                            .saturating_sub(shared_pause.total_pause_duration());

                        let raw_duration = match anomaly_tracker.process_timestamp(
                            remapped_ts,
                            timestamps,
                            wall_clock_elapsed,
                        ) {
                            Ok(d) => d,
                            Err(_) => {
                                warn!("Timestamp anomaly during drain, skipping frame");
                                skipped += 1;
                                continue;
                            }
                        };

                        if first_frame_offset.is_none() {
                            first_frame_offset = Some(
                                remap
                                    .duration()
                                    .saturating_sub(shared_pause.total_pause_duration())
                                    .saturating_sub(
                                        origin_lead.map_or(Duration::ZERO, |(_, lead)| lead),
                                    ),
                            );
                        }

                        let resynced = anomaly_tracker.take_resync_flag();
                        let drain_pause = shared_pause.total_pause_duration();
                        drift_tracker.prepare_video_anchor(&source_clock, drain_pause);
                        drift_tracker.waited_for_frame(false);
                        let duration = calculate_video_timestamp(
                            &mut drift_tracker,
                            timestamp,
                            raw_duration,
                            capture_elapsed(remap.raw_ns, drain_pause),
                            wall_clock_elapsed,
                            resynced || matches!(remap.outcome, SourceClockOutcome::HardReset),
                        );
                        let duration = shift_from_origin(duration, is_first_frame, origin_lead);
                        #[cfg(windows)]
                        if placed_after_stop_cut(
                            stop_cut.as_ref(),
                            timestamps,
                            shared_pause.total_pause_duration(),
                            first_frame_offset,
                            duration,
                            Duration::from_nanos(frame_duration_ns),
                        ) {
                            continue;
                        }
                        let duplicate = frame.duplicate();
                        muxer
                            .lock()
                            .await
                            .send_video_frame(frame, duration)
                            .map_err(|error| video_mux_send_error(frame_count, error))?;
                        timestamp_span.record(duration);
                        last_frame = duplicate;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        hit_limit = true;
                        #[cfg(target_os = "macos")]
                        if let Some(finish) = mux_exit.instant_video.get() {
                            finish.drain_timeout(drain_start.elapsed().saturating_sub(drain_timeout));
                        }
                        warn!(
                            "mux-video drain timed out after {:?}, closing channel",
                            drain_start.elapsed()
                        );
                        video_rx.close();
                        break;
                    }
                }
            }

            if drained > 0 || skipped > 0 || hit_limit {
                info!(
                    "mux-video drain complete: {} frames processed, {} errors (limit hit: {}) in {:?}",
                    drained,
                    skipped,
                    hit_limit,
                    drain_start.elapsed()
                );
            }
        }

        let final_pause_duration = shared_pause.total_pause_duration();
        // Video PTS begin at the first frame, which may arrive minutes after a portal request starts.
        let video_stopped_at = stopped_at.saturating_sub(first_frame_offset.unwrap_or(stopped_at));
        #[cfg(target_os = "macos")]
        let video_stopped_at = if let Some(finish) = mux_exit.instant_video.get() {
            let cut = finish
                .padding_end(stop_instant, timestamps.instant(), &shared_pause)
                .saturating_sub(first_frame_offset.unwrap_or(stopped_at))
                .min(video_stopped_at);
            let interval = Duration::from_nanos(frame_duration_ns);
            // If the last picture hit a full encoder queue, the two displaced padding copies
            // could have been its only way through. Retry at the original PTS until admitted.
            if was_cancelled
                && !shared_pause.check().0
                && let Some((_, last)) = timestamp_span.get()
                && static_video_tail_timestamp(last, video_stopped_at, interval).is_some()
                && static_video_tail_timestamp(last, cut, interval).is_none()
            {
                let mut muxer = muxer.lock().await;
                if let Some(frame) = last_frame.as_ref() {
                    for attempt in 1..=2 {
                        if !muxer.can_retry_video_frame(last) {
                            break;
                        }
                        let Some(retry) = frame.duplicate() else {
                            break;
                        };
                        muxer
                            .send_video_frame(retry, last)
                            .map_err(|error| video_mux_send_error(frame_count + attempt, error))?;
                    }
                }
            }
            cut
        } else {
            video_stopped_at
        };
        #[cfg(windows)]
        timestamp_span.mark_capture_end();

        if was_cancelled
            && !shared_pause.check().0
            && let Some(mut frame) = last_frame
            && let Some((_, last_timestamp)) = timestamp_span.get()
            && let Some(final_timestamp) = static_video_tail_timestamp(
                last_timestamp,
                video_stopped_at,
                Duration::from_nanos(frame_duration_ns),
            )
        {
            let penultimate_timestamp =
                final_timestamp.saturating_sub(Duration::from_nanos(frame_duration_ns));
            if penultimate_timestamp > last_timestamp
                && let Some(final_frame) = frame.duplicate()
            {
                muxer
                    .lock()
                    .await
                    .send_video_frame(frame, penultimate_timestamp)
                    .map_err(|error| video_mux_send_error(frame_count + 1, error))?;
                timestamp_span.record(penultimate_timestamp);
                frame_count += 1;
                frame = final_frame;
            }
            muxer
                .lock()
                .await
                .send_video_frame(frame, final_timestamp)
                .map_err(|error| video_mux_send_error(frame_count + 1, error))?;
            timestamp_span.record(final_timestamp);
            frame_count += 1;
        }

        if dropped_during_pause > 0 {
            debug!(
                dropped_during_pause,
                total_pause_ms = final_pause_duration.as_millis(),
                "Video frames dropped during pause"
            );
        }

        anomaly_tracker.log_stats_if_notable();
        if drift_tracker.capped_frame_count() > 0 {
            debug!(
                capped_frames = drift_tracker.capped_frame_count(),
                "Video frames capped to wall clock + tolerance"
            );
        }
        muxer.lock().await.stop();

        if let Some(Err(e)) = res {
            return Err(e);
        }

        if was_cancelled {
            info!(
                "mux-video finished after cancellation, total {} frames",
                frame_count
            );
        }

        frame_counter.store(frame_count, Ordering::Release);

        Ok(())
    });
    started
}

async fn stop_audio_sources_together(
    sources: &mut [ErasedAudioSource],
    required_scope: Option<&PipelineBuildScope>,
    capture_exit: &CaptureExit,
) -> Option<anyhow::Error> {
    let mut first_error = None;
    let results = futures::future::join_all(
        sources
            .iter_mut()
            .map(|source| (source.stop_fn)(source.inner.as_mut())),
    )
    .await;
    for (source, result) in sources.iter_mut().zip(results) {
        let cleanup_scope = source.cleanup_scope.take();
        if let Err(error) = result {
            capture_exit
                .source_stop_failed
                .store(true, Ordering::Release);
            if let Some(scope) = cleanup_scope.as_ref().or(required_scope) {
                scope.record_cleanup_error(error.to_string());
            }
            let _ = first_error.get_or_insert(error);
        }
    }
    first_error
}

/// Mixed audio drained at stop: keeps what was captured before `stop`, also
/// when it arrives late, and drops what sources captured after it.
fn clip_to_capture_time(
    mut frame: AudioFrame,
    timestamps: Timestamps,
    stop: Instant,
) -> Option<AudioFrame> {
    let start = timestamps.instant() + frame.timestamp.duration_since(timestamps);
    let kept = stop.saturating_duration_since(start).as_nanos() * u128::from(frame.inner.rate())
        / 1_000_000_000;
    if kept == 0 {
        return None;
    }
    if (kept as usize) < frame.inner.samples() {
        frame.inner.set_samples(kept as usize);
    }
    Some(frame)
}

/// Whether a video frame lands on the track more than one frame after the
/// stop request of `cut`. A frame handed over late can be stamped from the
/// wall clock instead of its capture time, so a frame captured before the
/// request can still land after it: placed there it would carry the track past
/// the stop. `duration` is the frame's position on the track, which starts at
/// `first_frame_offset` on the recording's paused-time-free timeline.
#[cfg(windows)]
fn placed_after_stop_cut(
    cut: Option<&StopCut>,
    timestamps: Timestamps,
    pause: Duration,
    first_frame_offset: Option<Duration>,
    duration: Duration,
    frame: Duration,
) -> bool {
    cut.and_then(StopCut::instant).is_some_and(|at| {
        let cut_on_track = at
            .saturating_duration_since(timestamps.instant())
            .saturating_sub(pause)
            .saturating_sub(first_frame_offset.unwrap_or_default());
        duration > cut_on_track + frame
    })
}

/// Clips `frame` at the stop request of `cut`, plus one audio buffer.
#[cfg(windows)]
fn clip_to_stop_cut(
    cut: Option<&StopCut>,
    frame: AudioFrame,
    timestamps: Timestamps,
) -> Option<AudioFrame> {
    match cut.and_then(StopCut::instant) {
        Some(at) => clip_to_capture_time(frame, timestamps, at + STOP_CUT_AUDIO_TOLERANCE),
        None => Some(frame),
    }
}

async fn stop_audio_sources(
    sources: &mut [ErasedAudioSource],
    required_scope: Option<&PipelineBuildScope>,
    capture_exit: &CaptureExit,
) -> Option<anyhow::Error> {
    let mut first_error = None;
    for source in sources {
        let result = (source.stop_fn)(source.inner.as_mut()).await;
        let cleanup_scope = source.cleanup_scope.take();
        if let Err(error) = result {
            capture_exit
                .source_stop_failed
                .store(true, Ordering::Release);
            if let Some(scope) = cleanup_scope.as_ref().or(required_scope) {
                scope.record_cleanup_error(error.to_string());
            }
            let _ = first_error.get_or_insert(error);
        }
    }
    first_error
}

struct PreparedAudioSources {
    audio_info: AudioInfo,
    audio_rx: mpsc::Receiver<AudioFrame>,
    erased_audio_sources: Vec<ErasedAudioSource>,
    has_wireless_source: bool,
}

impl PreparedAudioSources {
    #[allow(clippy::too_many_arguments)]
    pub fn configure<TMutex: AudioMuxer>(
        mut self,
        setup_ctx: &mut SetupCtx,
        muxer: Arc<Mutex<TMutex>>,
        stop_token: CancellationToken,
        timestamps: Timestamps,
        mut first_tx: Option<oneshot::Sender<Timestamp>>,
        shared_pause: SharedWallClockPause,
        has_video: bool,
        video_start_gate: Option<VideoStartGate>,
        start_gate: Option<RecordingStartGate>,
        gap_summary_slot: Arc<OnceLock<AudioGapSummary>>,
        audio_anchor: AudioAnchor,
    ) {
        let audio_info = self.audio_info;
        let mixed_audio = self.erased_audio_sources.len() > 1;
        let first_unsent_audio = setup_ctx.first_unsent_audio.clone();
        let instant_content = setup_ctx.instant_content.take();
        let instant_audio_stop = setup_ctx.instant_audio_stop;
        let has_wireless_source = self.has_wireless_source;
        let health_tx = setup_ctx.health_tx().clone();
        let master_clock = setup_ctx.master_clock().clone();
        let capture_exit = setup_ctx.capture_exit.clone();
        let required_scope =
            PipelineBuildScope::current().filter(PipelineBuildScope::requires_joined_stop);
        let allow_audio_degradation = has_video && required_scope.is_none();
        #[cfg(windows)]
        let stop_cut = StopCut::current();

        if audio_anchor == AudioAnchor::PipelineEpoch && video_start_gate.is_some() {
            warn!(
                "PipelineEpoch audio anchor is ignored when a video start gate \
                 aligns audio to the video track"
            );
        }

        #[cfg(any(windows, target_os = "macos", test))]
        let instant_origin = InstantScreenOrigin::current();
        #[cfg(any(windows, target_os = "macos", test))]
        let capture_time_pause = mixed_audio || instant_origin.is_some();
        #[cfg(not(any(windows, target_os = "macos", test)))]
        let capture_time_pause = mixed_audio;
        setup_ctx.tasks().spawn("mux-audio", {
            let stop_token = stop_token.child_token();
            let muxer = muxer.clone();
            async move {
                let mut timestamp_generator = AudioTimestampGenerator::from_master_clock_with_rate(
                    master_clock.clone(),
                    audio_info.sample_rate,
                );
                let sample_rate = audio_info.sample_rate;
                let mut dropped_during_pause: u64 = 0;
                let mut frame_count: u64 = 0;
                let mut gap_tracker = AudioGapTracker::new(has_wireless_source, timestamps);
                #[cfg(any(windows, target_os = "macos", test))]
                {
                    gap_tracker.instant_origin = instant_origin;
                }
                let mut gate_applied = video_start_gate.is_none();
                let mut start_gate = StartGateState::new(start_gate);

                let mut audio_degraded = false;

                let mut held_for_conversion = None;
                let res = stop_token
                    .run_until_cancelled(async {
                        #[cfg(any(windows, target_os = "macos", test))]
                        let mut wait_for_video = gap_tracker.instant_origin.clone();
                        while let Some(frame) = self.audio_rx.next().await {
                            #[cfg(any(windows, target_os = "macos", test))]
                            let frame = if let Some(origin) = wait_for_video.take()
                                && origin.converted.get().is_none()
                            {
                                // Stop can cancel the wait. Keep the first packet
                                // available to the same drain as the rest of the queue.
                                held_for_conversion = Some(frame);
                                origin.wait_for_conversion().await;
                                held_for_conversion.take().unwrap()
                            } else {
                                frame
                            };
                            #[cfg(windows)]
                            let Some(frame) = clip_to_stop_cut(stop_cut.as_ref(), frame, timestamps) else {
                                continue;
                            };
                            match process_audio_frame(
                                AudioFrameProcessContext {
                                    audio_info: &audio_info,
                                    sample_rate,
                                    master_clock: &master_clock,
                                    muxer: &muxer,
                                    health_tx: &health_tx,
                                    shared_pause: &shared_pause,
                                    capture_time_pause,
                                    video_start_gate: video_start_gate.as_ref(),
                                    start_gate: &start_gate.gate,
                                    allow_audio_degradation,
                                    origin: FrameProcessOrigin::Live,
                                    observed_at: Instant::now(),
                                    timestamps,
                                    anchor: audio_anchor,
                                },
                                AudioFrameProcessState {
                                    timestamp_generator: &mut timestamp_generator,
                                    gap_tracker: &mut gap_tracker,
                                    gate_applied: &mut gate_applied,
                                    held_before_start: &mut start_gate.held,
                                    start_admitted: &mut start_gate.admitted,
                                    first_tx: &mut first_tx,
                                    frame_count: &mut frame_count,
                                    dropped_during_pause: &mut dropped_during_pause,
                                },
                                frame,
                            )
                            .await
                            {
                                Ok(AudioFrameOutcome::Sent)
                                | Ok(AudioFrameOutcome::DroppedPaused)
                                | Ok(AudioFrameOutcome::DropFrame) => {}
                                Ok(AudioFrameOutcome::AudioDegraded) => {
                                    audio_degraded = true;
                                    break;
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        anyhow::ensure!(
                            required_scope.is_none() || stop_token.is_cancelled() || audio_degraded,
                            "Required audio source closed while capture was active"
                        );
                        Ok::<(), anyhow::Error>(())
                    })
                    .await;

                let was_cancelled = res.is_none();
                let mut audio_error = res.and_then(Result::err);
                if let Some(error) = &audio_error
                    && let Some(scope) = &required_scope
                {
                    scope.fail_required(format!("Required audio processing failed: {error:#}"));
                }
                let cancelled_at = Instant::now();
                let pause_at_stop = shared_pause.captured_pause_duration(cancelled_at);
                // The audio is drained and filled up to Stop, or up to the
                // stop request when Stop reached the pipeline after it.
                #[cfg(windows)]
                let cancelled_at = stop_cut
                    .as_ref()
                    .map_or(cancelled_at, |cut| cut.limit(cancelled_at, STOP_CUT_AUDIO_TOLERANCE));
                let cancellation_target_elapsed = if was_cancelled && !audio_degraded {
                    Some(cancelled_at.saturating_duration_since(timestamps.instant()).saturating_sub(pause_at_stop))
                } else {
                    None
                };

                let mut source_error = None;
                let mixed_sources_stopped = was_cancelled && mixed_audio;
                if mixed_sources_stopped {
                    // The mixer finishes once every input has ended (or at its
                    // own drain deadline), so its sources stop first, together:
                    // a source still capturing while another tears down would
                    // feed audio from after Stop into the drain.
                    // A device whose teardown hangs must not hang the
                    // recording: past the deadline the drain keeps what the
                    // mixer has, and dropping the sources ends their capture.
                    let stopped = tokio::time::timeout(
                        MIXER_STOP_TIMEOUT,
                        stop_audio_sources_together(
                            &mut self.erased_audio_sources,
                            required_scope.as_ref(),
                            &capture_exit,
                        ),
                    )
                    .await;
                    if let Ok(error) = stopped {
                        source_error = error;
                    } else {
                        capture_exit
                            .source_stop_failed
                            .store(true, Ordering::Release);
                        source_error = Some(anyhow!("Mixed audio sources did not stop within the stop deadline"));
                        warn!("Mixed audio sources did not stop within the stop deadline");
                        // Dropping a source with its cleanup scope would run
                        // the stop that just hung again, as scope cleanup.
                        for source in &mut self.erased_audio_sources {
                            source.cleanup_scope = None;
                        }
                    }
                    self.erased_audio_sources.clear();
                }

                if was_cancelled && !mixed_audio {
                    for source in &mut self.erased_audio_sources {
                        (source.finish_capture_fn)(source.inner.as_mut()).await;
                    }
                }

                let mut expired_frame = None;
                if was_cancelled && !audio_degraded {
                    let drain_start = std::time::Instant::now();
                    let drain_deadline = tokio::time::Instant::now() + MIXER_STOP_TIMEOUT;
                    let max_drain_frames = 500u64;
                    let mut drained = 0u64;
                    let mut skipped = 0u64;
                    let mut degraded_during_drain = false;

                    let drain_to_cutoff = instant_audio_stop && mixed_audio;
                    while drained < max_drain_frames || drain_to_cutoff {
                        let next = if mixed_audio {
                            if let Some(frame) = held_for_conversion.take() {
                                Some(frame)
                            } else {
                                match tokio::time::timeout_at(drain_deadline, self.audio_rx.next()).await {
                                    Ok(frame) => frame,
                                    Err(_) => {
                                        if instant_audio_stop {
                                            let _ = audio_error.get_or_insert_with(|| anyhow!("Mixed audio output did not close before the drain deadline"));
                                        }
                                        warn!(drained, "Mixed audio output did not close before the drain deadline; keeping the audio drained so far");
                                        break;
                                    }
                                }
                            }
                            .and_then(|frame| clip_to_capture_time(frame, timestamps, cancelled_at))
                        } else {
                            let next = held_for_conversion.take()
                                .or_else(|| self.audio_rx.try_next().ok().flatten());
                            #[cfg(windows)]
                            let next =
                                next.and_then(|frame| clip_to_stop_cut(stop_cut.as_ref(), frame, timestamps));
                            next
                        };
                        if drain_to_cutoff
                            && let Some(frame) = &next
                            && tokio::time::Instant::now() >= drain_deadline
                        {
                            expired_frame = Some(frame.timestamp);
                            break;
                        }
                        match next {
                            Some(frame) => match process_audio_frame(
                                AudioFrameProcessContext {
                                    audio_info: &audio_info,
                                    sample_rate,
                                    master_clock: &master_clock,
                                    muxer: &muxer,
                                    health_tx: &health_tx,
                                    shared_pause: &shared_pause,
                                    capture_time_pause,
                                    video_start_gate: video_start_gate.as_ref(),
                                    start_gate: &start_gate.gate,
                                    allow_audio_degradation,
                                    origin: FrameProcessOrigin::Drain,
                                    observed_at: Instant::now(),
                                    timestamps,
                                    anchor: audio_anchor,
                                },
                                AudioFrameProcessState {
                                    timestamp_generator: &mut timestamp_generator,
                                    gap_tracker: &mut gap_tracker,
                                    gate_applied: &mut gate_applied,
                                    held_before_start: &mut start_gate.held,
                                    start_admitted: &mut start_gate.admitted,
                                    first_tx: &mut first_tx,
                                    frame_count: &mut frame_count,
                                    dropped_during_pause: &mut dropped_during_pause,
                                },
                                frame,
                            )
                            .await
                            {
                                Ok(AudioFrameOutcome::Sent) => drained += 1,
                                Ok(AudioFrameOutcome::DroppedPaused)
                                | Ok(AudioFrameOutcome::DropFrame) => {}
                                Ok(AudioFrameOutcome::AudioDegraded) => {
                                    degraded_during_drain = true;
                                    break;
                                }
                                Err(error) => {
                                    if let Some(scope) = &required_scope {
                                        scope.fail_required(format!(
                                            "Required audio drain failed: {error:#}"
                                        ));
                                        let _ = audio_error.get_or_insert(error);
                                        break;
                                    }
                                    warn!(
                                        "mux-audio drain: error processing frame, skipping: {error:#}"
                                    );
                                    if instant_audio_stop {
                                        let _ = audio_error.get_or_insert(error);
                                    }
                                    skipped += 1;
                                }
                            },
                            None => break,
                        }
                    }

                    if drained > 0 || skipped > 0 || degraded_during_drain {
                        info!(
                            drained,
                            skipped,
                            degraded = degraded_during_drain,
                            elapsed_ms = drain_start.elapsed().as_millis() as u64,
                            "mux-audio drain complete"
                        );
                    }

                    if degraded_during_drain {
                        audio_degraded = true;
                    }
                }

                // A full mixer output can close before cancellation is observed. Its EOF
                // alone cannot distinguish a clean finish from an abandoned pre-Stop frame.
                for first in first_unsent_audio
                    .as_deref()
                    .and_then(OnceLock::get)
                    .into_iter()
                    .chain(expired_frame.as_ref())
                {
                    let start = timestamps.instant() + first.duration_since(timestamps);
                    let start = start_gate.gate.as_ref().map_or(start, |gate| {
                        gate.armed_instant().map_or(cancelled_at, |arm| arm.max(start))
                    });
                    let paused = pause_at_stop.saturating_sub(shared_pause.captured_pause_duration(start));
                    let active = cancelled_at.saturating_duration_since(start).saturating_sub(paused);
                    if active.as_nanos() * u128::from(sample_rate) >= 1_000_000_000 {
                        let _ = audio_error.get_or_insert_with(|| anyhow!("Mixed audio output was dropped before Stop"));
                    }
                }

                let final_pause_duration = if mixed_audio { pause_at_stop } else { shared_pause.total_pause_duration() };

                if let Some(scope) = &required_scope
                    && !mixed_sources_stopped
                {
                    source_error = stop_audio_sources(&mut self.erased_audio_sources, Some(scope), &capture_exit)
                        .await;
                }

                if let Some(target_elapsed) = cancellation_target_elapsed
                    && start_gate.allows_audio_padding()
                    && !audio_degraded
                    && audio_error.is_none()
                    && (!instant_audio_stop || source_error.is_none())
                    && !required_scope
                        .as_ref()
                        .is_some_and(PipelineBuildScope::has_recorded_error)
                {
                    // An epoch-anchored track that never received a frame
                    // (e.g. WASAPI loopback with no sound played the whole
                    // recording) still spans the recording: anchor it now so
                    // the fill below covers the full duration and the track
                    // reports a valid start.
                    if audio_anchor == AudioAnchor::PipelineEpoch && !gap_tracker.started() {
                        let epoch = audio_epoch(timestamps, start_gate.gate.as_ref());
                        let epoch_ts = Timestamp::Instant(epoch.instant());
                        gap_tracker.mark_started(epoch_ts, epoch.instant());
                        if let Some(first_tx) = first_tx.take() {
                            let _ = first_tx.send(epoch_ts);
                        }
                        info!("No audio frames arrived; anchoring silent track at epoch");
                    }

                    let audio_elapsed = timestamp_generator.next_timestamp(0);
                    // target_elapsed is epoch-relative; the audio timeline is
                    // track-local (zero = first muxed frame, or the epoch when
                    // head-anchored), so remove the track's start offset
                    // before comparing.
                    let track_target = gap_tracker
                        .track_start_offset()
                        .map(|offset| {
                            let offset = if capture_time_pause {
                                shared_pause.unpaused_offset(timestamps, offset)
                            } else {
                                offset
                            };
                            target_elapsed.saturating_sub(offset)
                        })
                        .unwrap_or(target_elapsed);
                    let tail_padding = audio_tail_padding_duration(audio_elapsed, track_target);
                    let start_samples = timestamp_generator.total_samples;
                    let tail_samples = timestamp_generator.advance_by_duration(tail_padding);

                    if tail_samples > 0 {
                        let frame_ts = Timestamp::Instant(timestamps.instant() + audio_elapsed);

                        if let Err(e) = send_silence_frames(
                            &muxer,
                            &audio_info,
                            frame_ts,
                            start_samples,
                            tail_samples,
                        )
                        .await
                        {
                            if allow_audio_degradation {
                                warn!(
                                    padding_ms = tail_padding.as_millis() as u64,
                                    samples = tail_samples,
                                    "Audio muxer rejected tail padding, \
                                     continuing video-only: {e}"
                                );
                                emit_health(
                                    &health_tx,
                                    PipelineHealthEvent::AudioDegradedToVideoOnly {
                                        reason: format!(
                                            "Tail padding rejected after frame {frame_count}: {e}"
                                        ),
                                    },
                                );
                            } else {
                                let error = anyhow!(
                                    "Audio muxer stopped accepting tail padding \
                                     after frame {frame_count}: {e}"
                                );
                                if let Some(scope) = &required_scope {
                                    scope.fail_required(format!(
                                        "Required audio tail failed: {error:#}"
                                    ));
                                    let _ = audio_error.get_or_insert(error);
                                } else if instant_audio_stop {
                                    let _ = audio_error.get_or_insert(error);
                                } else {
                                    return Err(error);
                                }
                            }
                        } else {
                            info!(
                                padding_ms = tail_padding.as_millis() as u64,
                                samples = tail_samples,
                                audio_end_ms = audio_elapsed.as_millis() as u64,
                                track_target_ms = track_target.as_millis() as u64,
                                target_ms = target_elapsed.as_millis() as u64,
                                "Padded audio tail with silence"
                            );
                        }
                    }
                }

                if dropped_during_pause > 0 {
                    debug!(
                        dropped_during_pause,
                        total_pause_ms = final_pause_duration.as_millis(),
                        "Audio frames dropped during pause (not counted in samples)"
                    );
                }

                if gap_tracker.silence_insertion_count > 0 || gap_tracker.overlap_event_count > 0 {
                    info!(
                        silence_insertions = gap_tracker.silence_insertion_count,
                        total_silence_ms = gap_tracker.total_silence_inserted.as_millis(),
                        overlap_events = gap_tracker.overlap_event_count,
                        overlap_dropped_frames = gap_tracker.overlap_dropped_frames,
                        total_overlap_trimmed_ms = gap_tracker.total_overlap_trimmed.as_millis(),
                        startup_overlap_trimmed_ms =
                            gap_tracker.startup_overlap_trimmed.as_millis(),
                        "Audio gap tracking summary at finish"
                    );
                }

                if gap_tracker.overlap_event_count > 0 {
                    let _ = gap_summary_slot.set(gap_tracker.gap_summary());
                }

                let warning = instant_content.filter(|_| audio_error.is_some()).map(|content| {
                    tokio::task::spawn_blocking(move || crate::instant_audio::report_incomplete(&content))
                });
                if required_scope.is_none() && !mixed_sources_stopped {
                    source_error = stop_audio_sources(&mut self.erased_audio_sources, None, &capture_exit).await;
                }

                if !has_video {
                    muxer.lock().await.stop();
                }

                if let Some(warning) = warning
                    && let Err(error) = warning.await
                {
                    error!(%error, "Incomplete audio warning task failed");
                }

                if instant_audio_stop && let Some(error) = source_error {
                    let error = error.context("Audio source shutdown unconfirmed");
                    return Err(match audio_error {
                        Some(media) => media.context(format!("{error:#}")),
                        None => error,
                    });
                }
                if let Some(error) = audio_error {
                    if allow_audio_degradation {
                        error!("Audio stream ended with error (video continues): {error:#}");
                    } else {
                        return Err(error);
                    }
                }

                Ok(())
            }
        });
    }
}

#[derive(Copy, Clone)]
enum FrameProcessOrigin {
    Live,
    Drain,
}

enum AudioFrameOutcome {
    Sent,
    DroppedPaused,
    DropFrame,
    AudioDegraded,
}

struct AudioFrameProcessContext<'a, TMutex: AudioMuxer> {
    audio_info: &'a AudioInfo,
    sample_rate: u32,
    master_clock: &'a Arc<MasterClock>,
    muxer: &'a Arc<Mutex<TMutex>>,
    health_tx: &'a HealthSender,
    shared_pause: &'a SharedWallClockPause,
    capture_time_pause: bool,
    video_start_gate: Option<&'a VideoStartGate>,
    start_gate: &'a Option<RecordingStartGate>,
    allow_audio_degradation: bool,
    origin: FrameProcessOrigin,
    observed_at: Instant,
    timestamps: Timestamps,
    anchor: AudioAnchor,
}

struct AudioFrameProcessState<'a> {
    timestamp_generator: &'a mut AudioTimestampGenerator,
    gap_tracker: &'a mut AudioGapTracker,
    gate_applied: &'a mut bool,
    held_before_start: &'a mut u64,
    start_admitted: &'a mut bool,
    first_tx: &'a mut Option<oneshot::Sender<Timestamp>>,
    frame_count: &'a mut u64,
    dropped_during_pause: &'a mut u64,
}

struct StartGateState {
    gate: Option<RecordingStartGate>,
    held: u64,
    admitted: bool,
}

impl StartGateState {
    fn allows_audio_padding(&self) -> bool {
        self.admitted || self.gate.as_ref().is_none_or(RecordingStartGate::is_armed)
    }

    fn new(gate: Option<RecordingStartGate>) -> Self {
        Self {
            gate,
            held: 0,
            admitted: false,
        }
    }
}

/// The instant an epoch-anchored audio track treats as time zero: the start
/// gate's arm point when the pipeline was primed ahead of the recording, else
/// the pipeline epoch.
fn audio_epoch(timestamps: Timestamps, start_gate: Option<&RecordingStartGate>) -> Timestamps {
    start_gate
        .and_then(RecordingStartGate::armed_at)
        .filter(|armed| armed.instant() > timestamps.instant())
        .unwrap_or(timestamps)
}

async fn process_audio_frame<TMutex: AudioMuxer>(
    ctx: AudioFrameProcessContext<'_, TMutex>,
    mut state: AudioFrameProcessState<'_>,
    frame: AudioFrame,
) -> anyhow::Result<AudioFrameOutcome> {
    if !ctx.capture_time_pause {
        return process_audio_frame_part(&ctx, &mut state, frame, None).await;
    }
    let Some(mut ranges) =
        ctx.shared_pause
            .captured_audio_ranges(&frame, ctx.timestamps, ctx.sample_rate)
    else {
        return process_audio_frame_part(&ctx, &mut state, frame, Some(Duration::ZERO)).await;
    };
    if ranges.len() == 1 && ranges[0].0 == 0 && ranges[0].1 == frame.inner.samples() {
        let (_, _, paused) = ranges.pop().unwrap();
        return process_audio_frame_part(&ctx, &mut state, frame, Some(paused)).await;
    }
    if ranges.is_empty() {
        *state.dropped_during_pause += 1;
        return Ok(AudioFrameOutcome::DroppedPaused);
    }
    let mut outcome = AudioFrameOutcome::DropFrame;
    for (begin, end, paused) in ranges {
        let mut inner = trim_audio_frame_front(&frame.inner, begin)
            .context("Could not split mixed audio at a capture-time pause boundary")?;
        inner.set_samples(end - begin);
        let offset = Duration::from_nanos(
            (begin as u128 * 1_000_000_000 / u128::from(ctx.sample_rate)) as u64,
        );
        let part = AudioFrame::new(inner, frame.timestamp + offset);
        match process_audio_frame_part(&ctx, &mut state, part, Some(paused)).await? {
            AudioFrameOutcome::AudioDegraded => return Ok(AudioFrameOutcome::AudioDegraded),
            AudioFrameOutcome::Sent => outcome = AudioFrameOutcome::Sent,
            _ => {}
        }
    }
    Ok(outcome)
}

async fn process_audio_frame_part<TMutex: AudioMuxer>(
    ctx: &AudioFrameProcessContext<'_, TMutex>,
    state: &mut AudioFrameProcessState<'_>,
    mut frame: AudioFrame,
    captured_pause_duration: Option<Duration>,
) -> anyhow::Result<AudioFrameOutcome> {
    let (is_paused, total_pause_duration) = captured_pause_duration
        .map(|duration| (false, duration))
        .unwrap_or_else(|| ctx.shared_pause.check());

    if is_paused {
        *state.dropped_during_pause += 1;
        return Ok(AudioFrameOutcome::DroppedPaused);
    }

    if let Some(gate) = ctx.start_gate {
        match gate.admit_audio(frame.timestamp, frame.inner.samples(), ctx.sample_rate) {
            AudioAdmission::Drop => {
                *state.held_before_start += 1;
                return Ok(AudioFrameOutcome::DropFrame);
            }
            AudioAdmission::Trim { samples } => {
                let Some(trimmed) = trim_audio_frame_front(&frame.inner, samples) else {
                    *state.held_before_start += 1;
                    return Ok(AudioFrameOutcome::DropFrame);
                };
                let trim_duration = Duration::from_nanos(
                    samples as u64 * 1_000_000_000 / u64::from(ctx.sample_rate.max(1)),
                );
                if !std::mem::replace(state.start_admitted, true) {
                    info!(
                        held_frames = *state.held_before_start,
                        trimmed_samples = samples,
                        "Start gate admitted first audio frame at the arm point"
                    );
                }
                frame = AudioFrame::new(trimmed, frame.timestamp + trim_duration);
            }
            AudioAdmission::Admit => {
                if !std::mem::replace(state.start_admitted, true) {
                    info!(
                        held_frames = *state.held_before_start,
                        admitted_after_arm_ms =
                            gate.offset_secs(frame.timestamp).unwrap_or_default() * 1000.0,
                        "Start gate admitted first audio frame"
                    );
                }
            }
        }
    }

    if !*state.gate_applied
        && let Some(gate) = ctx.video_start_gate
    {
        match apply_video_start_gate(
            gate,
            &frame,
            ctx.master_clock,
            state.timestamp_generator,
            ctx.sample_rate,
        )
        .await
        {
            VideoStartGateAction::UseFrame(adjusted) => {
                frame = adjusted;
                *state.gate_applied = true;
            }
            VideoStartGateAction::DropFrame => {
                trace!(
                    "First audio frame fully consumed by trim, \
                     awaiting next frame to re-apply gate"
                );
                return Ok(AudioFrameOutcome::DropFrame);
            }
            VideoStartGateAction::Passthrough => {
                *state.gate_applied = true;
            }
        }
    }

    let observed_at = ctx.observed_at;

    // Epoch-anchored tracks (intermittent sources like WASAPI loopback):
    // timeline zero is the pipeline epoch, so the stretch between the epoch
    // and the first captured frame is real recorded silence — synthesize it
    // and report the epoch as the track start. Pause time never reaches the
    // sample timeline, so it is excised from the head like everywhere else.
    let epoch = (ctx.anchor == AudioAnchor::PipelineEpoch && ctx.video_start_gate.is_none())
        .then(|| audio_epoch(ctx.timestamps, ctx.start_gate.as_ref()));
    #[cfg(any(windows, target_os = "macos", test))]
    let epoch = epoch.or_else(|| {
        let origin = state.gap_tracker.instant_origin.take()?;
        let epoch = origin.audio_epoch(
            ctx.timestamps,
            frame.timestamp,
            total_pause_duration,
            observed_at,
        )?;
        if !total_pause_duration.is_zero()
            && !ctx
                .shared_pause
                .captured_pause_duration(epoch.instant())
                .is_zero()
        {
            return None;
        }
        Some(epoch)
    });
    if let Some(epoch) = epoch
        && !state.gap_tracker.started()
    {
        let epoch_ts = Timestamp::Instant(epoch.instant());
        state.gap_tracker.mark_started(epoch_ts, epoch.instant());

        let head_secs = frame.timestamp.signed_duration_since_secs(epoch);
        let head = Duration::from_secs_f64(head_secs.max(0.0))
            .saturating_sub(total_pause_duration)
            // A capture timestamp can't credibly predate more wall time than
            // has actually elapsed since the epoch.
            .min(observed_at.saturating_duration_since(epoch.instant()));

        if !head.is_zero() {
            let start_samples = state.timestamp_generator.total_samples;
            let head_samples = state.timestamp_generator.advance_by_duration(head);

            if head_samples > 0 {
                info!(
                    head_ms = head.as_millis() as u64,
                    samples = head_samples,
                    "Anchoring audio track at pipeline epoch; \
                     filling head with silence up to first captured frame"
                );

                if let Err(e) = send_silence_frames(
                    ctx.muxer,
                    ctx.audio_info,
                    epoch_ts,
                    start_samples,
                    head_samples,
                )
                .await
                {
                    if ctx.allow_audio_degradation {
                        warn!(
                            "Audio muxer rejected head silence, \
                             degrading to video-only: {e}"
                        );
                        emit_health(
                            ctx.health_tx,
                            PipelineHealthEvent::AudioDegradedToVideoOnly {
                                reason: format!("Head silence rejected: {e}"),
                            },
                        );
                        return Ok(AudioFrameOutcome::AudioDegraded);
                    }
                    return Err(anyhow!("Audio muxer stopped accepting head silence: {e}"));
                }
            }
        }
    }

    if let Some(first_tx) = state.first_tx.take() {
        let anchor_ts = if let Some(epoch) = epoch {
            Timestamp::Instant(epoch.instant())
        } else {
            frame.timestamp
        };
        let _ = first_tx.send(anchor_ts);
    }

    state.gap_tracker.mark_started(frame.timestamp, observed_at);

    let sample_based_before = state.timestamp_generator.next_timestamp(0);
    let timeline_pause_duration = if ctx.capture_time_pause && !total_pause_duration.is_zero() {
        let first = state.gap_tracker.first_frame_ts.unwrap();
        total_pause_duration.saturating_sub(ctx.shared_pause.captured_pause_duration(
            ctx.timestamps.instant() + first.duration_since(ctx.timestamps),
        ))
    } else {
        total_pause_duration
    };

    if let Some(overlap_duration) = state.gap_tracker.detect_overlap(
        frame.timestamp,
        sample_based_before,
        timeline_pause_duration,
        observed_at,
    ) {
        let trim_samples = duration_to_sample_count(overlap_duration, ctx.sample_rate) as usize;
        let frame_samples = frame.inner.samples();

        if trim_samples >= frame_samples {
            state
                .gap_tracker
                .record_overlap(overlap_duration, true, *state.frame_count);
            debug!(
                frame_count = *state.frame_count,
                overlap_ms = overlap_duration.as_millis() as u64,
                frame_samples,
                trim_samples,
                "Dropping overlapping audio frame"
            );
            return Ok(AudioFrameOutcome::DropFrame);
        }

        if trim_samples > 0
            && let Some(trimmed) = trim_audio_frame_front(&frame.inner, trim_samples)
        {
            state
                .gap_tracker
                .record_overlap(overlap_duration, false, *state.frame_count);
            debug!(
                frame_count = *state.frame_count,
                overlap_ms = overlap_duration.as_millis() as u64,
                frame_samples,
                trim_samples,
                kept_samples = trimmed.samples(),
                "Trimmed overlapping audio frame"
            );
            frame = AudioFrame::new(trimmed, frame.timestamp);
        }
    }

    if let Some(gap_duration) = state.gap_tracker.detect_gap(
        frame.timestamp,
        sample_based_before,
        timeline_pause_duration,
        observed_at,
    ) {
        let start_samples = state.timestamp_generator.total_samples;
        let silence_samples = state.timestamp_generator.advance_by_duration(gap_duration);

        if silence_samples > 0 {
            if gap_duration >= LONG_SILENCE_LOG_THRESHOLD {
                // Long gaps are expected for intermittent sources (loopback
                // system audio while nothing plays); the wall-clock clamp in
                // capture_elapsed already vouched that this much real time
                // passed.
                info!(
                    gap_ms = gap_duration.as_millis(),
                    "Long audio gap; filling with silence"
                );
            }

            state.gap_tracker.record_insertion(gap_duration);

            // For device-backed sources a delivery gap is a real anomaly
            // worth surfacing; for epoch-anchored intermittent sources
            // (loopback system audio) silent stretches are the normal shape
            // of the stream, not a health problem.
            if ctx.anchor == AudioAnchor::FirstFrame {
                emit_health(
                    ctx.health_tx,
                    PipelineHealthEvent::AudioGapDetected {
                        gap_ms: gap_duration.as_millis() as u64,
                    },
                );
            }

            if let Err(e) = send_silence_frames(
                ctx.muxer,
                ctx.audio_info,
                frame.timestamp,
                start_samples,
                silence_samples,
            )
            .await
            {
                if ctx.allow_audio_degradation {
                    warn!(
                        frame_count = *state.frame_count,
                        "Audio muxer rejected silence frame, \
                         degrading to video-only: {e}"
                    );
                    emit_health(
                        ctx.health_tx,
                        PipelineHealthEvent::AudioDegradedToVideoOnly {
                            reason: format!(
                                "Silence frame rejected at frame {}: {e}",
                                *state.frame_count
                            ),
                        },
                    );
                    return Ok(AudioFrameOutcome::AudioDegraded);
                }
                return Err(anyhow!(
                    "Audio muxer stopped accepting frames \
                     at frame {}: {e}",
                    *state.frame_count
                ));
            }
        }
    }

    let frame_samples = frame.inner.samples() as u64;
    *state.frame_count += 1;

    let sample_based_timestamp = state.timestamp_generator.next_timestamp(frame_samples);
    let timestamp = sample_based_timestamp;

    if matches!(ctx.origin, FrameProcessOrigin::Live) && state.frame_count.is_multiple_of(500) {
        debug!(
            frame_count = *state.frame_count,
            sample_based_secs = sample_based_timestamp.as_secs_f64(),
            corrected_secs = timestamp.as_secs_f64(),
            total_samples = state.timestamp_generator.total_samples,
            total_pause_ms = total_pause_duration.as_millis(),
            silence_insertions = state.gap_tracker.silence_insertion_count,
            total_silence_ms = state.gap_tracker.total_silence_inserted.as_millis(),
            "Audio timestamp status"
        );
    }

    if let Err(e) = ctx.muxer.lock().await.send_audio_frame(frame, timestamp) {
        if ctx.allow_audio_degradation {
            warn!(
                frame_count = *state.frame_count,
                "Audio muxer rejected frame, \
                 degrading to video-only: {e}"
            );
            emit_health(
                ctx.health_tx,
                PipelineHealthEvent::AudioDegradedToVideoOnly {
                    reason: format!("Frame rejected at frame {}: {e}", *state.frame_count),
                },
            );
            return Ok(AudioFrameOutcome::AudioDegraded);
        }
        return Err(anyhow!(
            "Audio muxer stopped accepting frames \
             at frame {}: {e}",
            *state.frame_count
        ));
    }

    Ok(AudioFrameOutcome::Sent)
}

async fn setup_audio_sources(
    setup_ctx: &mut SetupCtx,
    mut audio_sources: Vec<AudioSourceSetupFn>,
    stop_token: CancellationToken,
    timestamps: Timestamps,
) -> anyhow::Result<Option<PreparedAudioSources>> {
    if audio_sources.is_empty() {
        return Ok(None);
    }

    let mut erased_audio_sources = vec![];
    let (audio_tx, audio_rx) = mpsc::channel(128);

    let audio_info = if audio_sources.len() == 1 {
        let source = (audio_sources.swap_remove(0))(audio_tx, setup_ctx).await?;
        let info = source.audio_info;
        erased_audio_sources.push(source);
        info
    } else {
        let required_scope =
            PipelineBuildScope::current().filter(PipelineBuildScope::requires_joined_stop);
        let mut audio_mixer = AudioMixer::builder()
            .with_timestamps(timestamps)
            .with_master_clock(setup_ctx.master_clock().clone())
            .with_health_tx(setup_ctx.health_tx().clone());
        if required_scope.is_some() {
            audio_mixer = audio_mixer.with_required_inputs(stop_token.clone());
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = oneshot::channel::<anyhow::Result<()>>();

        for audio_source_setup in audio_sources {
            let (tx, rx) = mpsc::channel(128);
            let source = (audio_source_setup)(tx, setup_ctx).await?;

            audio_mixer.add_source(source.audio_info, rx);
            erased_audio_sources.push(source);
        }

        let instant_audio_stop = setup_ctx.instant_audio_stop;
        if instant_audio_stop {
            setup_ctx.first_unsent_audio =
                Some(audio_mixer.track_instant_audio_stop(setup_ctx.instant_content.clone()));
        }
        setup_ctx.tasks().spawn_thread("audio-mixer", {
            let stop_flag = stop_flag.clone();
            move || {
                #[cfg(windows)]
                let _mmcss = cap_mediafoundation_utils::MmcssAudioHandle::register_audio();
                let result = audio_mixer.run(audio_tx, ready_tx, stop_flag);
                if let Some(scope) = required_scope {
                    if let Err(error) = &result {
                        scope.fail_required(format!("Required audio mixer failed: {error:#}"));
                    }
                    result
                } else if instant_audio_stop {
                    result
                } else {
                    Ok(())
                }
            }
        });

        setup_ctx.tasks().spawn(
            "audio-mixer-stop",
            stop_token.child_token().cancelled_owned().map(move |_| {
                stop_flag.store(true, atomic::Ordering::Relaxed);
                Ok(())
            }),
        );

        ready_rx
            .await
            .map_err(|_| anyhow::format_err!("Audio mixer crashed"))??;

        AudioMixer::INFO
    };

    let has_wireless_source = erased_audio_sources
        .iter()
        .any(|s| s.audio_info.is_wireless_transport);

    for source in &mut erased_audio_sources {
        (source.start_fn)(source.inner.as_mut()).await?;
    }

    Ok(Some(PreparedAudioSources {
        audio_info,
        audio_rx,
        erased_audio_sources,
        has_wireless_source,
    }))
}

pub type DoneFut = Shared<BoxFuture<'static, Result<(), PipelineDoneError>>>;

/// Forwards the first timestamp to the receiver `stop` consumes and to a
/// watch observers can read while the pipeline records.
fn observe_first_timestamp(
    first_rx: oneshot::Receiver<Timestamp>,
) -> (
    oneshot::Receiver<Timestamp>,
    tokio::sync::watch::Receiver<Option<Timestamp>>,
) {
    let (forward_tx, forward_rx) = oneshot::channel();
    let (seen_tx, seen_rx) = tokio::sync::watch::channel(None);
    tokio::spawn(async move {
        if let Ok(timestamp) = first_rx.await {
            seen_tx.send_replace(Some(timestamp));
            let _ = forward_tx.send(timestamp);
        }
    });
    (forward_rx, seen_rx)
}

pub struct OutputPipeline {
    joined_stop: bool,
    path: PathBuf,
    pub first_timestamp_rx: oneshot::Receiver<Timestamp>,
    first_timestamp: tokio::sync::watch::Receiver<Option<Timestamp>>,
    video_info: Option<VideoInfo>,
    stop_token: Option<DropGuard>,
    done_fut: DoneFut,
    shared_pause: SharedWallClockPause,
    cancel_token: CancellationToken,
    video_frame_count: Arc<AtomicU64>,
    video_timestamp_span: Arc<VideoTimestampSpan>,
    health_rx: Option<HealthReceiver>,
    audio_gap_summary: Arc<OnceLock<AudioGapSummary>>,
    digital_silence_ms: Arc<AtomicU64>,
    capture_exit: Arc<CaptureExit>,
}

pub struct FinishedOutputPipeline {
    pub path: PathBuf,
    pub first_timestamp: Timestamp,
    pub video_info: Option<VideoInfo>,
    pub video_frame_count: u64,
    /// First and last video timestamps sent to the muxer; the real encoded
    /// media span for VFR content.
    pub video_timestamp_span: Option<(Duration, Duration)>,
    pub audio_gap_summary: Option<AudioGapSummary>,
    pub digital_silence_ms: Option<u32>,
    /// Set when the screen source was not delivering at stop: how far into
    /// the video its last frame is.
    pub screen_stopped_updating_at: Option<Duration>,
}

pub(crate) struct OutputPipelineStopOutcome {
    pub(crate) finished: FinishedOutputPipeline,
    pub(crate) media_error: Option<anyhow::Error>,
    /// `media_error` is the pipeline's own failure: it ended with an error,
    /// then every task exited and its sources stopped.
    pub(crate) pipeline_failed: bool,
}

#[derive(Clone, Default)]
pub struct PipelineStopSignal {
    user_stopped: Arc<AtomicBool>,
}

impl PipelineStopSignal {
    pub fn mark_user_stopped(&self) {
        self.user_stopped.store(true, Ordering::Release);
    }

    fn user_stopped(&self) -> bool {
        self.user_stopped.load(Ordering::Acquire)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Screen capture stopped from macOS sharing controls")]
pub struct PipelineStoppedByUser;

/// The muxer never received a video frame, so the track has no media to
/// finalize: an empty output rather than a broken one. Studio leaves such a
/// segment out and keeps the rest of the recording.
#[derive(Debug, thiserror::Error)]
#[error("No video frames were captured")]
pub struct NoVideoFramesCaptured;

#[derive(Clone, Debug)]
pub struct PipelineDoneError(Arc<anyhow::Error>);

impl std::fmt::Display for PipelineDoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for PipelineDoneError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.as_ref().source()
    }
}

impl PipelineDoneError {
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn from_message(message: String) -> Self {
        Self(Arc::new(anyhow!(message)))
    }

    pub fn is_caused_by<T>(&self) -> bool
    where
        T: std::error::Error + 'static,
    {
        self.0
            .chain()
            .any(|cause| cause.downcast_ref::<T>().is_some())
    }
}

impl CaptureExit {
    pub(crate) fn joined(&self) -> bool {
        STOP_CONFIRMED_BY_JOINED_TASKS && self.joined.load(Ordering::Acquire)
    }
}

impl OutputPipeline {
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn capture_exit(&self) -> Arc<CaptureExit> {
        self.capture_exit.clone()
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// The first frame's capture timestamp once the pipeline has one, while
    /// it records (`first_timestamp_rx` is consumed by `stop`).
    pub fn first_timestamp_watch(&self) -> tokio::sync::watch::Receiver<Option<Timestamp>> {
        self.first_timestamp.clone()
    }

    /// Stops like [`Self::stop_with_outcome`], but a pipeline still finishing
    /// at the stop limit calls `late` and is then waited for without a limit,
    /// so slow work completes instead of being abandoned.
    #[cfg(windows)]
    pub(crate) async fn stop_with_outcome_or_late(
        mut self,
        late: impl FnOnce(),
    ) -> anyhow::Result<OutputPipelineStopOutcome> {
        if !self.joined_stop {
            drop(self.stop_token.take());
            if tokio::time::timeout(PIPELINE_STOP_TIMEOUT, self.done_fut.clone())
                .await
                .is_err()
            {
                late();
                self.joined_stop = true;
            }
        }
        self.stop_with_outcome().await
    }

    pub async fn stop(self) -> anyhow::Result<FinishedOutputPipeline> {
        let outcome = self.stop_with_outcome().await?;
        match outcome.media_error {
            Some(error) => Err(error),
            None => Ok(outcome.finished),
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn request_instant_save(&self, requested_at: Instant) {
        self.capture_exit.instant_video.get_or_init(|| {
            InstantVideoFinish::new(requested_at, Instant::now() + Duration::from_secs(30))
        });
    }

    pub(crate) async fn stop_with_outcome(mut self) -> anyhow::Result<OutputPipelineStopOutcome> {
        drop(self.stop_token.take());
        #[cfg(target_os = "macos")]
        if !self.joined_stop
            && let Some(finish) = self.capture_exit.instant_video.get()
        {
            finish
                .wait_for_completion(self.done_fut.clone(), PIPELINE_STOP_TIMEOUT)
                .await?;
            self.joined_stop = true;
        }

        let mut pipeline_failed = false;
        let media_error = if self.joined_stop {
            match self.done_fut.clone().await {
                Err(error) if error.is_caused_by::<PipelineStoppedByUser>() => None,
                Err(error) if error.is_caused_by::<OopMediaFailureAfterJoin>() => {
                    Some(anyhow::Error::new(error))
                }
                Err(error) if self.capture_exited() => {
                    pipeline_failed = true;
                    Some(anyhow::Error::new(error))
                }
                Err(error) => return Err(error.into()),
                Ok(()) => None,
            }
        } else {
            match tokio::time::timeout(PIPELINE_STOP_TIMEOUT, self.done_fut.clone()).await {
                Ok(Err(error)) if error.is_caused_by::<PipelineStoppedByUser>() => None,
                Ok(Err(error)) if error.is_caused_by::<OopMediaFailureAfterJoin>() => {
                    Some(anyhow::Error::new(error))
                }
                Ok(Err(error)) if self.capture_exited() => {
                    pipeline_failed = true;
                    Some(anyhow::Error::new(error))
                }
                Ok(Err(error)) => return Err(error.into()),
                Ok(Ok(())) => None,
                Err(_) => {
                    return Err(anyhow!(
                        "Pipeline stop timed out after {}s — tasks may still be running",
                        PIPELINE_STOP_TIMEOUT.as_secs()
                    ));
                }
            }
        };

        let first_timestamp = match tokio::time::timeout(
            Duration::from_secs(1),
            self.first_timestamp_rx,
        )
        .await
        {
            Ok(Ok(ts)) => ts,
            Ok(Err(_)) => {
                warn!(
                    "first_timestamp channel was dropped without sending a value, defaulting to now"
                );
                Timestamp::Instant(Instant::now())
            }
            Err(_) => {
                warn!("first_timestamp receive timed out after 1s, defaulting to now");
                Timestamp::Instant(Instant::now())
            }
        };

        Ok(OutputPipelineStopOutcome {
            finished: FinishedOutputPipeline {
                path: self.path,
                first_timestamp,
                video_info: self.video_info,
                video_frame_count: self.video_frame_count.load(Ordering::Acquire),
                video_timestamp_span: self.video_timestamp_span.get(),
                audio_gap_summary: self.audio_gap_summary.get().copied(),
                digital_silence_ms: match self.digital_silence_ms.load(Ordering::Relaxed) {
                    0 => None,
                    ms => Some(u32::try_from(ms).unwrap_or(u32::MAX)),
                },
                #[cfg(windows)]
                screen_stopped_updating_at: self
                    .capture_exit
                    .screen_not_delivering
                    .load(Ordering::Acquire)
                    .then(|| self.video_timestamp_span.capture_end())
                    .flatten(),
                #[cfg(not(windows))]
                screen_stopped_updating_at: None,
            },
            media_error,
            pipeline_failed,
        })
    }

    /// The pipeline ended with an error, but every task exited and its
    /// sources stopped, so nothing of it is still capturing.
    fn capture_exited(&self) -> bool {
        self.capture_exit.joined()
    }

    pub fn pause(&self) {
        self.shared_pause.set_paused_at(true, Instant::now());
    }

    pub fn resume(&self) {
        self.shared_pause.set_paused_at(false, Instant::now());
    }

    pub fn video_info(&self) -> Option<VideoInfo> {
        self.video_info
    }

    pub fn done_fut(&self) -> DoneFut {
        self.done_fut.clone()
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel_token.clone()
    }

    pub fn cancel(&self) {
        self.cancel_token.cancel();
    }

    pub fn take_health_rx(&mut self) -> Option<HealthReceiver> {
        self.health_rx.take()
    }
}

pub struct ChannelVideoSourceConfig<TVideoFrame> {
    info: VideoInfo,
    rx: flume::Receiver<TVideoFrame>,
}

impl<TVideoFrame> ChannelVideoSourceConfig<TVideoFrame> {
    pub fn new(info: VideoInfo, rx: flume::Receiver<TVideoFrame>) -> Self {
        Self { info, rx }
    }
}

pub struct ChannelVideoSource<TVideoFrame>(VideoInfo, PhantomData<TVideoFrame>);

impl<TVideoFrame: VideoFrame> VideoSource for ChannelVideoSource<TVideoFrame> {
    type Config = ChannelVideoSourceConfig<TVideoFrame>;
    type Frame = TVideoFrame;

    async fn setup(
        config: Self::Config,
        mut video_tx: mpsc::Sender<Self::Frame>,
        _: &mut SetupCtx,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let cancellation = PipelineBuildScope::current().map(|scope| scope.cancellation());
        spawn_capture_task(async move {
            let forward = async move {
                while let Ok(frame) = config.rx.recv_async().await {
                    let _ = video_tx.send(frame).await;
                }
            };
            if let Some(cancellation) = cancellation {
                tokio::select! {
                    _ = cancellation.cancelled() => {}
                    _ = forward => {}
                }
            } else {
                forward.await;
            }
        });

        Ok(Self(config.info, PhantomData))
    }

    fn video_info(&self) -> VideoInfo {
        self.0
    }
}

pub struct ChannelAudioSource {
    info: AudioInfo,
}

pub struct ChannelAudioSourceConfig {
    info: AudioInfo,
    rx: mpsc::Receiver<AudioFrame>,
}

impl ChannelAudioSourceConfig {
    pub fn new(info: AudioInfo, rx: mpsc::Receiver<AudioFrame>) -> Self {
        Self { info, rx }
    }
}

impl AudioSource for ChannelAudioSource {
    type Config = ChannelAudioSourceConfig;

    fn setup(
        mut config: Self::Config,
        mut tx: mpsc::Sender<AudioFrame>,
        _: &mut SetupCtx,
    ) -> impl Future<Output = anyhow::Result<Self>> + 'static {
        let cancellation = PipelineBuildScope::current().map(|scope| scope.cancellation());
        spawn_capture_task(async move {
            let forward = async move {
                while let Some(frame) = config.rx.next().await {
                    let _ = tx.send(frame).await;
                }
            };
            if let Some(cancellation) = cancellation {
                tokio::select! {
                    _ = cancellation.cancelled() => {}
                    _ = forward => {}
                }
            } else {
                forward.await;
            }
        });

        async move { Ok(ChannelAudioSource { info: config.info }) }
    }

    fn audio_info(&self) -> AudioInfo {
        self.info
    }
}

pub struct AudioFrame {
    pub inner: ::ffmpeg::frame::Audio,
    pub timestamp: Timestamp,
}

impl AudioFrame {
    pub fn new(inner: ::ffmpeg::frame::Audio, timestamp: Timestamp) -> Self {
        Self { inner, timestamp }
    }
}

impl Deref for AudioFrame {
    type Target = ffmpeg::frame::Audio;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

pub trait VideoSource: Send + 'static {
    type Config;
    type Frame: VideoFrame;

    fn setup(
        config: Self::Config,
        video_tx: mpsc::Sender<Self::Frame>,
        ctx: &mut SetupCtx,
    ) -> impl std::future::Future<Output = anyhow::Result<Self>> + Send
    where
        Self: Sized;

    fn video_info(&self) -> VideoInfo;

    fn start(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
        future::ready(Ok(())).boxed()
    }

    fn stop(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
        future::ready(Ok(())).boxed()
    }
}

struct ErasedAudioSource {
    cleanup_scope: Option<PipelineBuildScope>,
    inner: Box<dyn Any + Send>,
    audio_info: AudioInfo,
    start_fn: fn(&mut dyn Any) -> BoxFuture<'_, anyhow::Result<()>>,
    finish_capture_fn: fn(&mut dyn Any) -> BoxFuture<'_, ()>,
    stop_fn: fn(&mut dyn Any) -> BoxFuture<'_, anyhow::Result<()>>,
}

impl ErasedAudioSource {
    pub fn new<TAudio: AudioSource>(source: TAudio) -> Self {
        Self {
            cleanup_scope: PipelineBuildScope::current(),
            audio_info: source.audio_info(),
            start_fn: |raw| {
                raw.downcast_mut::<TAudio>()
                    .expect("Wrong type")
                    .start()
                    .boxed()
            },
            finish_capture_fn: |raw| {
                raw.downcast_mut::<TAudio>()
                    .expect("Wrong type")
                    .finish_capture()
                    .boxed()
            },
            stop_fn: |raw| {
                raw.downcast_mut::<TAudio>()
                    .expect("Wrong type")
                    .stop()
                    .boxed()
            },
            inner: Box::new(source),
        }
    }
}

impl Drop for ErasedAudioSource {
    fn drop(&mut self) {
        if let Some(scope) = self.cleanup_scope.take() {
            let mut inner = std::mem::replace(&mut self.inner, Box::new(()));
            let stop = self.stop_fn;
            scope.spawn_cleanup(async move { stop(inner.as_mut()).await });
        }
    }
}

pub trait AudioSource: Send + 'static {
    type Config: Send;

    fn setup(
        config: Self::Config,
        tx: mpsc::Sender<AudioFrame>,
        ctx: &mut SetupCtx,
    ) -> impl Future<Output = anyhow::Result<Self>> + Send + 'static
    where
        Self: Sized;

    fn audio_info(&self) -> AudioInfo;

    fn start(&mut self) -> impl Future<Output = anyhow::Result<()>> + Send {
        async { Ok(()) }
    }

    /// Hands over everything the source still holds before a single-source
    /// track takes its final drain at Stop. Sources that send every frame as
    /// it is captured have nothing to do.
    fn finish_capture(&mut self) -> impl Future<Output = ()> + Send {
        async {}
    }

    fn stop(&mut self) -> impl Future<Output = anyhow::Result<()>> + Send {
        async { Ok(()) }
    }
}

pub trait VideoFrame: Send + 'static {
    #[cfg(target_os = "macos")]
    fn screen_callback_age(&self) -> Option<Duration> {
        None
    }

    fn timestamp(&self) -> Timestamp;

    fn duplicate(&self) -> Option<Self>
    where
        Self: Sized,
    {
        None
    }
}

pub trait Muxer: Send + 'static {
    type Config;

    fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        tasks: &mut TaskPool,
    ) -> impl Future<Output = anyhow::Result<Self>> + Send
    where
        Self: Sized;

    fn stop(&mut self) {}

    #[cfg(target_os = "macos")]
    fn set_instant_video_finish(&mut self, _finish: InstantVideoFinish) {}

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>>;

    fn set_health_sender(&mut self, _tx: HealthSender) {}
}

pub trait AudioMuxer: Muxer {
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()>;
}

pub trait VideoMuxer: Muxer {
    type VideoFrame;

    #[cfg(target_os = "macos")]
    fn can_retry_video_frame(&self, _timestamp: Duration) -> bool {
        false
    }

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.6.1 Niri logs only said "connect PipeWire stream to portal node".
    #[test]
    fn a_task_failure_names_its_root_cause() {
        let error = anyhow!("Invalid argument (os error 22)")
            .context("connect PipeWire stream to portal node");
        assert_eq!(
            task_failure("wayland-pipewire-capture-thread", &error).to_string(),
            "Task wayland-pipewire-capture-thread failed: connect PipeWire stream to portal node: Invalid argument (os error 22)"
        );
    }

    #[cfg(not(target_os = "linux"))]
    mod video_skipped_frames {
        use super::*;

        const FRAME_NS: u64 = 16_666_666;
        const LATENCY: Duration = Duration::from_millis(30);

        fn source_frames(total: u64, skips: &[(u64, u64)]) -> Vec<Duration> {
            (0..total)
                .filter(|frame| {
                    !skips
                        .iter()
                        .any(|&(start, count)| *frame >= start && *frame < start + count)
                })
                .map(|frame| Duration::from_nanos(frame * 1_000_000_000 / 60))
                .collect()
        }

        fn mux_chain(frames: &[Duration], source: SourceClockState) -> Vec<Duration> {
            mux_chain_at(frames, source, FRAME_NS, true)
        }

        // `defer_off_source: false` is the anchor rule before off-source-time
        // deferral: only a pending skip defers it.
        fn mux_chain_at(
            frames: &[Duration],
            source: SourceClockState,
            frame_ns: u64,
            defer_off_source: bool,
        ) -> Vec<Duration> {
            mux_chain_with_clock(
                frames,
                source,
                frame_ns,
                defer_off_source,
                remap_video_timestamp,
            )
        }

        fn mux_chain_with_clock(
            frames: &[Duration],
            mut source: SourceClockState,
            frame_ns: u64,
            defer_off_source: bool,
            remap_video_timestamp: VideoRemap,
        ) -> Vec<Duration> {
            let timestamps = Timestamps::now();
            let master = MasterClock::new(timestamps, 48_000);
            let mut anomaly = TimestampAnomalyTracker::new("video");
            let mut drift = VideoDriftTracker::new();
            frames
                .iter()
                .map(|&elapsed| {
                    let timestamp = Timestamp::Instant(timestamps.instant() + elapsed);
                    let remap = remap_video_timestamp(&mut source, &master, timestamp, frame_ns);
                    let wall = elapsed + LATENCY;
                    let raw_duration = anomaly
                        .process_timestamp(
                            Timestamp::Instant(timestamps.instant() + remap.duration()),
                            timestamps,
                            wall,
                        )
                        .unwrap();
                    if defer_off_source {
                        drift.prepare_video_anchor(&source, Duration::ZERO);
                    } else {
                        drift.defer_anchor(source.lag_pending());
                    }
                    calculate_video_timestamp(
                        &mut drift,
                        timestamp,
                        raw_duration,
                        capture_elapsed(remap.raw_ns, Duration::ZERO),
                        wall,
                        anomaly.take_resync_flag()
                            || matches!(remap.outcome, SourceClockOutcome::HardReset),
                    )
                })
                .collect()
        }

        fn settled_offset_ms(frames: &[Duration], output: &[Duration]) -> f64 {
            let index = frames
                .iter()
                .position(|frame| *frame >= Duration::from_secs(5))
                .unwrap();
            (output[index].as_secs_f64() - frames[index].as_secs_f64()) * 1000.0
        }

        fn video_source() -> SourceClockState {
            SourceClockState::new("video").detecting_skipped_frames()
        }

        #[test]
        fn screen_capture_preserves_the_stale_handoff_boundary() {
            for (prior_ms, crossing_ms, expected_anchor) in
                [(1950, 2000, false), (1970, 1998, true)]
            {
                for origin_ms in [0, 37] {
                    let timestamps = Timestamps::now();
                    let master = MasterClock::new(timestamps, 48_000);
                    let mut clock = SourceClockState::new("video");
                    let mut tracker = VideoDriftTracker::new();
                    let mut anomaly = TimestampAnomalyTracker::new("video");
                    for ms in [0, prior_ms, crossing_ms, 2200] {
                        let stamp = Timestamp::Instant(
                            timestamps.instant() + Duration::from_millis(origin_ms + ms),
                        );
                        let remap = clock.remap_screen(&master, stamp, 1_000_000_000 / 30);
                        let wall = Duration::from_millis(ms + if ms == 2200 { 120 } else { 5 });
                        let source = anomaly
                            .process_timestamp(
                                Timestamp::Instant(timestamps.instant() + remap.duration()),
                                timestamps,
                                wall,
                            )
                            .unwrap();
                        tracker.prepare_video_anchor(&clock, Duration::ZERO);
                        tracker.waited_for_frame(ms == 2200);
                        let saved = calculate_video_timestamp(
                            &mut tracker,
                            stamp,
                            source,
                            capture_elapsed(remap.raw_ns, Duration::ZERO),
                            wall,
                            false,
                        );
                        if ms == crossing_ms {
                            assert_eq!(tracker.anchor.is_some(), expected_anchor);
                        }
                        let expected_ms = if ms == 2200 && expected_anchor {
                            2315
                        } else {
                            ms
                        };
                        assert!(
                            saved.abs_diff(Duration::from_millis(expected_ms))
                                <= Duration::from_micros(1),
                            "{prior_ms} {ms} {saved:?}"
                        );
                    }
                }
            }
        }

        #[tokio::test]
        async fn studio_screen_clock_keeps_large_pipeline_setup_off_the_callers_stack() {
            let small = with_studio_screen_clock(async { 7_u8 });
            let state = [7_u8; 32 * 1024];
            let large = with_studio_screen_clock(async move {
                tokio::task::yield_now().await;
                assert!(InstantScreenOrigin::current().is_none());
                std::hint::black_box(&state)[0]
            });
            assert_eq!(size_of_val(&large), size_of_val(&small));
            assert_eq!(large.await, small.await);
        }

        #[tokio::test]
        async fn studio_screen_keeps_capture_timestamps_across_startup_and_later_drops() {
            let frames = source_frames(420, &[(15, 2), (188, 3), (244, 7)]);
            let run = |clock| {
                mux_chain_with_clock(
                    &frames,
                    SourceClockState::new("video"),
                    FRAME_NS,
                    true,
                    clock,
                )
            };
            let camera = run(video_clock());
            assert!((settled_offset_ms(&frames, &camera) + 33.333).abs() < 0.01);
            let clock = with_studio_screen_clock(async {
                assert!(InstantScreenOrigin::current().is_none());
                video_clock()
            })
            .await;
            let output = run(clock);
            assert_eq!(output.len(), frames.len());
            for (&capture, &saved) in frames.iter().zip(&output) {
                assert!(
                    saved.abs_diff(capture) <= Duration::from_micros(1),
                    "{capture:?} became {saved:?}"
                );
            }
            assert_eq!(run(video_clock()), camera);
        }

        #[tokio::test]
        async fn instant_screen_mic_keeps_slow_updates_on_capture_time() {
            for (refresh, first_tick) in [(60, 3), (64, 2), (64, 3), (120, 6)] {
                let frames = std::iter::once(Duration::ZERO)
                    .chain((0..120_u64).map(|i| {
                        let tick = first_tick + i * refresh / 15;
                        Duration::from_nanos(tick * 1_000_000_000 / refresh)
                    }))
                    .collect::<Vec<_>>();
                let run = |clock| {
                    mux_chain_with_clock(
                        &frames,
                        SourceClockState::new("video"),
                        1_000_000_000 / 30,
                        true,
                        clock,
                    )
                };
                let legacy = run(remap_video_timestamp);
                for gated in [false, true] {
                    let clock = InstantScreenOrigin::scope(gated, async {
                        assert_eq!(InstantScreenOrigin::current().is_none(), gated);
                        video_clock()
                    })
                    .await;
                    let output = run(clock);
                    assert_eq!(output.len(), frames.len());
                    assert_eq!(output[0], Duration::ZERO);
                    assert!(output.windows(2).all(|pair| pair[1] > pair[0]));
                    for (&capture, &saved) in frames.iter().zip(&output) {
                        assert!(
                            saved.abs_diff(capture) <= Duration::from_micros(1),
                            "{refresh} Hz starting on tick {first_tick}: {capture:?} became {saved:?}"
                        );
                    }
                    assert_eq!(run(video_clock()), legacy);
                }
            }
        }

        #[tokio::test]
        async fn instant_screen_mic_does_not_anchor_on_a_repeated_sample() {
            let frames = [0_u64, 115, 117, 119, 119, 123, 127, 131, 135, 139]
                .map(|tick| Duration::from_nanos(tick * 1_000_000_000 / 60));
            for gated in [false, true] {
                let clock = InstantScreenOrigin::scope(gated, async { video_clock() }).await;
                let output = mux_chain_with_clock(
                    &frames,
                    SourceClockState::new("video"),
                    1_000_000_000 / 30,
                    true,
                    clock,
                );
                assert!(output[4] > output[3]);
                for (&saved, &capture) in output.iter().zip(&frames).skip(5) {
                    assert!(
                        saved.abs_diff(capture) <= Duration::from_micros(1),
                        "Repeated stamp shifted later frames from {capture:?} to {saved:?}"
                    );
                }
            }
        }

        #[test]
        fn displaced_screen_anchor_respects_the_deferral_limit_and_pause() {
            for (pause_after_start, waited) in [
                (Duration::ZERO, false),
                (Duration::ZERO, true),
                (Duration::from_millis(40), false),
                (Duration::from_millis(40), true),
            ] {
                let timestamps = Timestamps::now();
                let master = MasterClock::new(timestamps, 48_000);
                let mut clock = SourceClockState::new("video");
                let mut tracker = VideoDriftTracker::new();
                let delta = 1_000_000_000 / 30;
                for (index, tick) in [0_u64, 115, 117, 119, 119, 123, 127]
                    .into_iter()
                    .enumerate()
                {
                    let elapsed = Duration::from_nanos(tick * 1_000_000_000 / 60);
                    let pause = if index == 0 {
                        Duration::ZERO
                    } else {
                        pause_after_start
                    };
                    let stamp = Timestamp::Instant(timestamps.instant() + elapsed + pause);
                    let remap = clock.remap_screen(&master, stamp, delta);
                    let wall = elapsed
                        + if index < 4 {
                            LATENCY
                        } else {
                            Duration::from_millis(1300)
                        };
                    tracker.prepare_video_anchor(&clock, pause);
                    tracker.waited_for_frame(waited && index == 4);
                    let output = tracker.calculate_capture_timestamp(
                        remap.duration().saturating_sub(pause),
                        capture_elapsed(remap.raw_ns, pause),
                        wall,
                        false,
                    );
                    if index == 4 {
                        assert!(tracker.anchor.is_some());
                        assert!(output > Duration::from_secs(2));
                    }
                    if index > 4 {
                        assert!(
                            output.abs_diff(elapsed) <= Duration::from_micros(1),
                            "forced anchor shifted {elapsed:?} to {output:?}"
                        );
                    }
                }
            }
        }

        #[tokio::test]
        async fn instant_screen_mic_preserves_uninterrupted_video() {
            for fps in [30, 60] {
                let interval = 1_000_000_000 / fps;
                let frames = frames_at(360, interval);
                let run = |clock| {
                    mux_chain_with_clock(
                        &frames,
                        SourceClockState::new("video"),
                        interval,
                        true,
                        clock,
                    )
                };
                let legacy = run(remap_video_timestamp);
                for gated in [false, true] {
                    let clock = InstantScreenOrigin::scope(gated, async { video_clock() }).await;
                    let output = run(clock);
                    assert_eq!(output.len(), legacy.len());
                    let ticks = |t: Duration| (t.as_nanos() * 90_000 + 500_000_000) / 1_000_000_000;
                    for (&saved, &reference) in output.iter().zip(&legacy) {
                        assert!(saved.abs_diff(reference) <= Duration::from_nanos(1));
                        assert_eq!(ticks(saved), ticks(reference));
                    }
                }
            }
        }

        #[test]
        fn startup_skips_keep_video_on_source_time_after_anchor() {
            let reference = source_frames(420, &[]);
            let reference_offset =
                settled_offset_ms(&reference, &mux_chain(&reference, video_source()));
            for dropped in [1, 2, 4, 5, 8] {
                let frames = source_frames(420, &[(1, dropped)]);
                let offset = settled_offset_ms(&frames, &mux_chain(&frames, video_source()));
                assert!(
                    (offset - reference_offset).abs() < 0.5,
                    "dropped={dropped}: settled offset {offset:.3}ms vs {reference_offset:.3}ms"
                );
            }
        }

        #[test]
        fn startup_skips_without_detection_shift_video_early() {
            let reference = source_frames(420, &[]);
            let reference_offset = settled_offset_ms(
                &reference,
                &mux_chain(&reference, SourceClockState::new("legacy")),
            );
            for dropped in [1, 2, 4] {
                let frames = source_frames(420, &[(1, dropped)]);
                let offset = settled_offset_ms(
                    &frames,
                    &mux_chain(&frames, SourceClockState::new("legacy")),
                );
                let shift = reference_offset - offset;
                assert!(
                    (shift - dropped as f64 * FRAME_NS as f64 / 1e6).abs() < 0.5,
                    "dropped={dropped}: shift {shift:.3}ms"
                );
            }
        }

        #[test]
        fn skip_on_anchor_frame_defers_anchor_to_source_time() {
            let reference = source_frames(420, &[]);
            let reference_offset =
                settled_offset_ms(&reference, &mux_chain(&reference, video_source()));
            for start in 118..124 {
                for dropped in [1, 2, 4] {
                    let frames = source_frames(420, &[(start, dropped)]);
                    let output = mux_chain(&frames, video_source());
                    let offset = settled_offset_ms(&frames, &output);
                    assert!(
                        (offset - reference_offset).abs() < 0.5,
                        "skip {start}+{dropped}: settled offset {offset:.3}ms vs {reference_offset:.3}ms"
                    );
                    for pair in output.windows(2) {
                        assert!(pair[1] > pair[0]);
                    }
                }
            }
        }

        fn frames_at(total: u64, frame_ns: u64) -> Vec<Duration> {
            (0..total)
                .map(|frame| Duration::from_nanos(frame * frame_ns))
                .collect()
        }

        fn shifted(frames: &[Duration], index: usize, shift_ns: i64) -> Vec<Duration> {
            let mut frames = frames.to_vec();
            frames[index] =
                Duration::from_nanos((frames[index].as_nanos() as i64 + shift_ns) as u64);
            frames
        }

        #[test]
        fn refresh_off_anchor_frame_defers_anchor_to_source_time() {
            // A frame delivered a refresh early is stamped late; one a refresh
            // late is snapped early. 60 fps on 120 Hz, and 30 fps on 120 Hz and
            // 60 Hz, around the 2 s anchor.
            for (frame_ns, refresh_ns, around) in [
                (FRAME_NS, 8_333_333i64, 118..124),
                (33_333_333, 8_333_333, 58..64),
                (33_333_333, 16_666_667, 58..64),
            ] {
                let reference = frames_at(14 * 1_000_000_000 / frame_ns / 2, frame_ns);
                let reference_offset = settled_offset_ms(
                    &reference,
                    &mux_chain_at(&reference, video_source(), frame_ns, true),
                );
                for shift_ns in [-refresh_ns, refresh_ns] {
                    for start in around.clone() {
                        let frames = shifted(&reference, start, shift_ns);
                        let output = mux_chain_at(&frames, video_source(), frame_ns, true);
                        let offset = settled_offset_ms(&frames, &output);
                        assert!(
                            (offset - reference_offset).abs() < 0.5,
                            "{frame_ns}ns frames, frame {start} shifted {shift_ns}ns: settled offset {offset:.3}ms vs {reference_offset:.3}ms"
                        );
                        assert!(output.windows(2).all(|pair| pair[1] > pair[0]));
                    }
                }
            }
        }

        #[test]
        fn jittered_source_keeps_the_previous_cadence() {
            // Capture times 0.25 to 0.45 of a frame off the cadence on every
            // frame put every frame past the off-source bound, so the anchor
            // waits for ANCHOR_DEFERRAL_LIMIT_SECS: up to then the cadence
            // stamps every frame, after it both rules follow capture time.
            for frame_ns in [FRAME_NS, 33_333_333] {
                for seed in 0..5u64 {
                    let mut state = 0x7177 + seed;
                    let mut next = move || {
                        state = state
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        (state >> 11) as f64 / (1u64 << 53) as f64
                    };
                    let frames: Vec<Duration> = (0..(6 * 1_000_000_000 / frame_ns))
                        .map(|frame| {
                            let magnitude = 0.25 + 0.2 * next();
                            let sign = if next() < 0.5 { 1.0 } else { -1.0 };
                            let jitter = if frame > 0 {
                                (sign * magnitude * frame_ns as f64) as i64
                            } else {
                                0
                            };
                            Duration::from_nanos((frame as i64 * frame_ns as i64 + jitter) as u64)
                        })
                        .collect();
                    let deferred = mux_chain_at(&frames, video_source(), frame_ns, true);
                    let previous = mux_chain_at(&frames, video_source(), frame_ns, false);
                    assert!(deferred.windows(2).all(|pair| pair[1] > pair[0]));
                    assert!(previous.windows(2).all(|pair| pair[1] > pair[0]));
                    for (index, frame) in frames.iter().enumerate().skip(1) {
                        let secs = frame.as_secs_f64();
                        if secs < 1.9 {
                            assert_eq!(deferred[index], previous[index], "frame {index}");
                        } else if (2.1..2.9).contains(&secs) {
                            let step = deferred[index].saturating_sub(deferred[index - 1]);
                            assert!(
                                step.as_nanos().abs_diff(u128::from(frame_ns)) < 1_000,
                                "frame {index}: {step:?}"
                            );
                        } else if secs > 3.2 {
                            assert_eq!(
                                deferred[index].saturating_sub(deferred[index - 1]),
                                previous[index].saturating_sub(previous[index - 1]),
                                "frame {index}"
                            );
                        }
                    }
                }
            }
        }

        #[test]
        fn slow_display_anchors_where_it_did_before() {
            // 60 fps on 59.94 Hz: the cadence is 2 ms behind source time at the
            // anchor, under the off-source bound.
            let frames: Vec<Duration> = (0..420u64)
                .map(|frame| Duration::from_nanos(frame * 1_001_000_000 / 60))
                .collect();
            assert_eq!(
                mux_chain_at(&frames, video_source(), FRAME_NS, true),
                mux_chain_at(&frames, video_source(), FRAME_NS, false)
            );
        }

        #[test]
        fn timeline_without_skips_matches_legacy_smoothing() {
            let frames = source_frames(420, &[]);
            assert_eq!(
                mux_chain(&frames, video_source()),
                mux_chain(&frames, SourceClockState::new("legacy"))
            );
        }
    }

    #[tokio::test]
    async fn next_frame_reports_whether_the_loop_waited() {
        let (mut tx, mut rx) = mpsc::channel::<u32>(4);
        tx.try_send(1).unwrap();
        assert_eq!(next_frame(&mut rx).await, (Some(1), false));

        let sender = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tx.try_send(2).unwrap();
        });
        assert_eq!(next_frame(&mut rx).await, (Some(2), true));
        sender.await.unwrap();
        assert_eq!(next_frame(&mut rx).await, (None, false));
    }

    // Sources on the host clock after the warmup anchor: stamped by capture
    // time, with the wall clock (when the mux loop processed the frame) only
    // bounding the output and bridging detected discontinuities.
    #[cfg(not(target_os = "linux"))]
    mod video_capture_clock {
        use super::*;

        const FPS: f64 = 30.0;
        const EXACT: Duration = Duration::from_micros(1);

        fn secs(value: f64) -> Duration {
            Duration::from_secs_f64(value)
        }

        fn capture(frame: u64) -> Duration {
            secs(frame as f64 / FPS)
        }

        struct Frame {
            capture: Duration,
            wall: Duration,
            discontinuity: bool,
            waited: bool,
        }

        fn frame(capture: Duration, wall: Duration) -> Frame {
            Frame {
                capture,
                wall,
                discontinuity: false,
                waited: true,
            }
        }

        fn run(frames: &[Frame]) -> (Vec<Duration>, VideoDriftTracker) {
            let mut tracker = VideoDriftTracker::new();
            let output = frames
                .iter()
                .map(|f| {
                    tracker.waited_for_frame(f.waited);
                    calculate_video_timestamp(
                        &mut tracker,
                        Timestamp::Instant(Instant::now()),
                        f.capture,
                        f.capture,
                        f.wall,
                        f.discontinuity,
                    )
                })
                .collect();
            (output, tracker)
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn screen_callback_rejects_unknown_or_paused_samples() {
            let base = Timestamps::now();
            let pause = SharedWallClockPause::new(Arc::new(AtomicBool::new(false)));
            let at = |pos| Timestamp::MachAbsoluteTime(base.mach_absolute_time() + secs(pos));
            let check = |age, timestamp, total| {
                let (_, measured, resume) = pause.check_with_resume();
                assert_eq!(total, measured);
                SharedWallClockPause::screen_callback_age(age, timestamp, base, total, resume)
                    .is_some_and(timely_screen_callback)
            };
            let timely = Some(Duration::from_millis(50));
            assert!(check(timely, at(1.0), Duration::ZERO));
            assert!(!check(None, at(1.0), Duration::ZERO));
            assert!(!check(
                Some(Duration::from_nanos(50_000_001)),
                at(1.0),
                Duration::ZERO
            ));
            assert!(!check(
                timely,
                Timestamp::Instant(base.instant()),
                Duration::ZERO
            ));
            pause.set_paused_at(true, base.instant() + secs(2.0));
            pause.set_paused_at(false, base.instant() + secs(12.0));
            for time in [1.0, 2.5, 11.99] {
                assert!(!check(timely, at(time), secs(10.0)));
            }
            assert!(check(timely, at(12.1), secs(10.0)));
            let slow = Some(secs(1.117));
            let (_, measured, resume) = pause.check_with_resume();
            for (timestamp, expected) in [
                (at(1.0), None),
                (at(11.99), None),
                (at(12.1), slow),
                (Timestamp::Instant(base.instant()), None),
            ] {
                assert_eq!(
                    SharedWallClockPause::screen_callback_age(
                        slow, timestamp, base, measured, resume
                    ),
                    expected
                );
            }
        }

        #[cfg(target_os = "macos")]
        fn warmed_screen_clock() -> VideoDriftTracker {
            let frames: Vec<_> = (0..120)
                .map(|i| frame(capture(i), capture(i) + secs(0.015)))
                .collect();
            run(&frames).1
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn late_callback_bounds_the_wait_for_an_idle_mux() {
            for (capture, age, wall, expected) in [
                (4.17, 1.83, 6.015, 6.0),
                (4.17, 1.83, 9.015, 6.0),
                (5.771, 0.229, 6.015, 6.0),
                (5.771, 0.229, 6.615, 6.0),
                (6.0, 0.210, 6.245, 6.23),
                (4.0, 2.108933, 9.215175, 6.108933),
                (4.0, 0.080, 4.155, 4.0),
            ] {
                let mut tracker = warmed_screen_clock();
                tracker.waited_for_frame(true);
                tracker.screen_callback_age = Some(secs(age));
                let output = tracker.calculate_capture_timestamp(
                    secs(capture),
                    secs(capture),
                    secs(wall),
                    false,
                );
                assert!(
                    output.abs_diff(secs(expected)) <= EXACT,
                    "{capture} {age} {wall} -> {output:?}"
                );
                assert!(tracker.screen_callback_age.is_none());
                let later = tracker.calculate_capture_timestamp(
                    secs(10.0),
                    secs(10.0),
                    secs(10.015),
                    false,
                );
                assert!(later.abs_diff(secs(10.0)) <= EXACT);
            }
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn delayed_screen_callback_never_moves_a_stale_picture_before_it_existed() {
            for stale_ms in [51, 229, 500, 999, 1000, 1100, 1800] {
                let capture = secs(7.0).saturating_sub(Duration::from_millis(stale_ms));
                for delay_ms in [0, 1, 49, 50, 51, 250, 2000] {
                    let wall = secs(7.015) + Duration::from_millis(delay_ms);
                    let mut clock = warmed_screen_clock();
                    clock.waited_for_frame(true);
                    clock.screen_callback_age = Some(Duration::from_millis(stale_ms));
                    let output = clock.calculate_capture_timestamp(capture, capture, wall, false);
                    assert!(
                        output + EXACT >= secs(7.0),
                        "{stale_ms} {delay_ms}: {output:?}"
                    );
                    assert!(
                        output <= secs(7.0) + Duration::from_millis(delay_ms.min(50)) + EXACT,
                        "{stale_ms} {delay_ms}: {output:?}"
                    );
                }
            }
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn delayed_callback_cannot_change_queued_quiet_or_reset_frames() {
            for (source, wall, waited, reset) in [
                (0.05, 2.0, true, false),
                (4.0, 4.9, true, false),
                (4.0, 8.0, false, false),
                (6.0, 6.2, false, false),
                (6.0, 8.0, true, true),
                (7.5, 5.0, true, false),
            ] {
                let mut control = if source < 1.0 {
                    VideoDriftTracker::new()
                } else {
                    warmed_screen_clock()
                };
                let mut trial = if source < 1.0 {
                    VideoDriftTracker::new()
                } else {
                    warmed_screen_clock()
                };
                for clock in [&mut control, &mut trial] {
                    clock.waited_for_frame(waited);
                }
                trial.screen_callback_age = Some(Duration::from_millis(70));
                let expected = control.calculate_capture_timestamp(
                    secs(source),
                    secs(source),
                    secs(wall),
                    reset,
                );
                let actual = trial.calculate_capture_timestamp(
                    secs(source),
                    secs(source),
                    secs(wall),
                    reset,
                );
                assert_eq!(expected, actual);
                assert_eq!(
                    control.clock_drift.expected_lag_ns(),
                    trial.clock_drift.expected_lag_ns()
                );
                assert!(trial.screen_callback_age.is_none());
            }
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn screen_callback_distinguishes_handoff_delay_from_stale_capture() {
            for (source, handoff) in [
                (4.17, 6.015),
                (5.771, 6.015),
                (6.0, 6.9),
                (4.0, 5.3),
                (120.0, 121.1),
            ] {
                for (timely, waited) in [(true, true), (false, true), (false, false)] {
                    let mut clock = warmed_screen_clock();
                    clock.waited_for_frame(waited);
                    clock.screen_callback_age = timely.then_some(Duration::ZERO);
                    let pts = clock.calculate_capture_timestamp(
                        secs(source),
                        secs(source),
                        secs(handoff),
                        false,
                    );
                    let target = if timely || !waited {
                        source
                    } else {
                        handoff - 0.015
                    };
                    assert!(
                        pts.abs_diff(secs(target)) <= EXACT,
                        "{source} {handoff} {timely} {waited} {pts:?}"
                    );
                    assert!(clock.screen_callback_age.is_none());
                }
            }
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn screen_callback_preserves_distinct_frames_across_delayed_burst() {
            let mut clock = warmed_screen_clock();
            let mut previous = Duration::ZERO;
            for (id, delay) in [
                (7745, 0.0),
                (7772, 1.033056),
                (7803, 0.800836),
                (7857, 0.658870),
                (7899, 0.308882),
                (7903, 0.275560),
                (7907, 0.242238),
            ] {
                let source = secs(4.0 + f64::from(id - 7745) / 120.0);
                clock.waited_for_frame(true);
                clock.screen_callback_age = Some(Duration::ZERO);
                let pts = clock.calculate_capture_timestamp(
                    source,
                    source,
                    source + secs(0.015 + delay),
                    false,
                );
                assert!(pts.abs_diff(source) <= EXACT, "{id} {pts:?}");
                assert!(pts.saturating_sub(previous) >= Duration::from_millis(33));
                previous = pts;
            }
            clock.screen_callback_age = Some(Duration::ZERO);
            let next = clock.calculate_capture_timestamp(secs(6.4), secs(6.4), secs(6.475), false);
            assert!(next.abs_diff(secs(6.4)) <= EXACT);
            let stale = clock.calculate_capture_timestamp(secs(7.0), secs(7.0), secs(7.244), false);
            assert!(
                stale.abs_diff(secs(7.229)) <= EXACT,
                "stale return {stale:?}"
            );
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn screen_callback_keeps_warmup_resets_wall_bound_and_drain() {
            for (source, wall, reset, waited) in [
                (0.1, 0.8, false, true),
                (4.4, 6.2, true, true),
                (5.0, 4.2, false, true),
                (4.7, 6.3, false, false),
            ] {
                let mut plain = if source < 1.0 {
                    VideoDriftTracker::new()
                } else {
                    warmed_screen_clock()
                };
                let mut proven = if source < 1.0 {
                    VideoDriftTracker::new()
                } else {
                    warmed_screen_clock()
                };
                plain.waited_for_frame(waited);
                proven.waited_for_frame(waited);
                proven.screen_callback_age = Some(Duration::ZERO);
                let expected = plain.calculate_capture_timestamp(
                    secs(source),
                    secs(source),
                    secs(wall),
                    reset,
                );
                let actual = proven.calculate_capture_timestamp(
                    secs(source),
                    secs(source),
                    secs(wall),
                    reset,
                );
                assert_eq!(actual, expected);
                assert_eq!(plain.capped_frame_count(), proven.capped_frame_count());
                assert_eq!(
                    plain.clock_drift.expected_lag_ns(),
                    proven.clock_drift.expected_lag_ns()
                );
                assert!(proven.screen_callback_age.is_none());
            }
        }

        fn legacy(frames: &[Frame]) -> Vec<Duration> {
            let mut tracker = VideoDriftTracker::new();
            frames
                .iter()
                .map(|f| tracker.calculate_timestamp(f.capture, f.wall))
                .collect()
        }

        // Frames processed in capture order, each `delay(frame)` after its capture
        // but never before the previous one was processed (one mux loop).
        fn processed(count: u64, delay: impl Fn(u64) -> Duration) -> Vec<Frame> {
            let mut wall = Duration::ZERO;
            (0..count)
                .map(|i| {
                    let handed_over = capture(i) + delay(i);
                    let waited = handed_over >= wall;
                    wall = wall.max(handed_over);
                    Frame {
                        waited,
                        ..frame(capture(i), wall)
                    }
                })
                .collect()
        }

        fn assert_on_capture_time(frames: &[Frame], output: &[Duration]) {
            for (i, (f, out)) in frames.iter().zip(output).enumerate() {
                assert!(
                    out.abs_diff(f.capture) <= EXACT,
                    "frame {i}: pts {out:?} vs capture {:?} (processed at {:?})",
                    f.capture,
                    f.wall
                );
            }
        }

        #[test]
        fn warmup_and_anchor_match_legacy() {
            let frames = processed(300, |i| Duration::from_millis(5 + (i * 7919) % 40));
            let (output, _) = run(&frames);
            let reference = legacy(&frames);
            let anchor = frames
                .iter()
                .position(|f| f.wall >= secs(2.0) && f.capture >= secs(2.0))
                .unwrap();
            assert_eq!(output[..=anchor], reference[..=anchor]);
        }

        #[test]
        fn stall_on_the_anchor_frame_does_not_shift_later_frames() {
            // The anchor frame (the first processed after 2 s) waits 860 ms
            // and the backlog behind it drains at once: the probe failure.
            let frames = processed(300, |i| match i {
                60 => Duration::from_millis(860),
                _ => Duration::from_millis(12),
            });
            let (output, _) = run(&frames);
            assert_on_capture_time(&frames, &output);

            let old = legacy(&frames);
            let late = old[200].as_secs_f64() - frames[200].capture.as_secs_f64();
            assert!(
                late < -0.8,
                "legacy must show the bug this test guards: {late:.3}s"
            );
        }

        #[test]
        fn processing_delay_never_reaches_timestamps() {
            let mut rng = 0x5eed_u64;
            let delays: Vec<Duration> = (0..1800)
                .map(|_| {
                    rng = rng
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let spike = (rng >> 60) == 0;
                    let ms = (rng >> 33) % 40 + if spike { 300 } else { 0 };
                    Duration::from_millis(ms)
                })
                .collect();
            let frames = processed(1800, |i| delays[i as usize]);
            let (output, tracker) = run(&frames);
            assert_on_capture_time(&frames, &output);
            assert_eq!(tracker.capped_frame_count(), 0);
        }

        #[test]
        fn drain_burst_at_stop_keeps_capture_cadence() {
            let mut frames = processed(150, |_| Duration::from_millis(10));
            let stop = capture(170) + Duration::from_millis(300);
            frames.extend((150..170).map(|i| frame(capture(i), stop + Duration::from_micros(i))));
            let (output, _) = run(&frames);
            assert_on_capture_time(&frames, &output);
        }

        #[test]
        fn delivery_gap_stays_in_the_timeline() {
            // A static screen: no frames for 3 s, then capture resumes. The
            // anomaly tracker keeps such wall-confirmed gaps in the source time.
            let frames: Vec<Frame> = (0..300u64)
                .filter(|i| !(100..190).contains(i))
                .map(|i| frame(capture(i), capture(i) + Duration::from_millis(15)))
                .collect();
            let (output, _) = run(&frames);
            assert_on_capture_time(&frames, &output);
        }

        #[test]
        fn clock_reset_is_bridged_by_the_wall_clock_gap() {
            let mut frames = processed(120, |_| Duration::from_millis(10));
            let last_wall = frames.last().unwrap().wall;
            // The source clock restarts at zero after a 2.5 s hard reset.
            for k in 0..60u64 {
                frames.push(Frame {
                    capture: capture(k),
                    wall: last_wall + secs(2.5) + capture(k),
                    discontinuity: k == 0,
                    waited: true,
                });
            }
            let (output, _) = run(&frames);
            assert_on_capture_time(&frames[..120], &output[..120]);
            let bridge = output[120].saturating_sub(output[119]);
            assert!(bridge.abs_diff(secs(2.5)) <= EXACT, "bridge {bridge:?}");
            for k in 121..180 {
                assert!(
                    output[k].saturating_sub(output[k - 1]).abs_diff(capture(1)) <= EXACT,
                    "frame {k} keeps the capture cadence after the reset"
                );
            }
        }

        #[test]
        fn clock_reset_behind_the_recording_base_keeps_advancing() {
            // After the anchor the source clock restarts 5 s before the
            // recording's base, so raw capture times turn negative.
            let raw = |ns: i64| capture_elapsed(ns, Duration::ZERO);
            let frame_ns = 1_000_000_000 / FPS as i64;
            let mut frames: Vec<Frame> = (0..120i64)
                .map(|i| Frame {
                    capture: raw(i * frame_ns),
                    ..frame(
                        capture(i as u64),
                        capture(i as u64) + Duration::from_millis(10),
                    )
                })
                .collect();
            let last_wall = frames.last().unwrap().wall;
            for k in 0..60i64 {
                frames.push(Frame {
                    capture: raw(-5_000_000_000 + k * frame_ns),
                    wall: last_wall + capture(1) + capture(k as u64),
                    discontinuity: k == 0,
                    waited: true,
                });
            }
            let mut tracker = VideoDriftTracker::new();
            let output: Vec<Duration> = frames
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    tracker.waited_for_frame(f.waited);
                    calculate_video_timestamp(
                        &mut tracker,
                        Timestamp::Instant(Instant::now()),
                        capture(i.min(119) as u64),
                        f.capture,
                        f.wall,
                        f.discontinuity,
                    )
                })
                .collect();
            for k in 121..180 {
                assert!(
                    output[k].saturating_sub(output[k - 1]).abs_diff(capture(1)) <= EXACT,
                    "frame {k}: {:?} after {:?}",
                    output[k],
                    output[k - 1]
                );
            }
        }

        #[test]
        fn source_jumping_ahead_keeps_the_wall_clock_stamp() {
            // The capture clock jumps 0.5 s ahead (under the anomaly tracker's
            // 2 s threshold) without real time passing.
            let frames: Vec<Frame> = (0..240u64)
                .map(|i| {
                    let skew = if i >= 150 { secs(0.5) } else { Duration::ZERO };
                    frame(capture(i) + skew, capture(i) + Duration::from_millis(20))
                })
                .collect();
            let (output, tracker) = run(&frames);
            assert_on_capture_time(&frames[..150], &output[..150]);
            for (f, out) in frames.iter().zip(&output) {
                assert!(*out <= f.wall + secs(VIDEO_WALL_CLOCK_TOLERANCE_SECS));
            }
            let step = output[150].saturating_sub(output[149]);
            assert!(step <= capture(1) + EXACT, "glitch absorbed, step {step:?}");
            for k in 151..240 {
                assert!(output[k].saturating_sub(output[k - 1]).abs_diff(capture(1)) <= EXACT);
            }
            assert!(tracker.capped_frame_count() > 0);
        }

        #[test]
        fn one_off_forward_glitch_costs_one_frame() {
            let latency = Duration::from_millis(20);
            let frames: Vec<Frame> = (0..240u64)
                .map(|i| {
                    let glitch = if i == 150 { secs(1.5) } else { Duration::ZERO };
                    frame(capture(i) + glitch, capture(i) + latency)
                })
                .collect();
            let (output, _) = run(&frames);
            assert_eq!(output[150], legacy(&frames)[150]);
            assert!(output[150].abs_diff(capture(150)) <= EXACT);
            for (i, (f, out)) in frames.iter().zip(&output).enumerate() {
                if i != 150 {
                    assert!(out.abs_diff(f.capture) <= EXACT, "frame {i}");
                }
            }
        }

        // An hour at 30 fps from a source whose clock runs `rate` faster than
        // the host clock (negative: slower), handed over 10-15 ms after
        // capture, with a 1.5 s mux stall every 5 minutes and a frame handed
        // over 300 ms late every 97 s. Returns the frames and the host time
        // each was captured at.
        fn hour_of_frames(rate: f64) -> (Vec<Frame>, Vec<Duration>) {
            hour_of_frames_with_delivery(rate, |_| Duration::ZERO)
        }

        // As `hour_of_frames`, with frame `i` handed over `extra(i)` later
        // (the source's delivery delay changing, not its clock).
        fn hour_of_frames_with_delivery(
            rate: f64,
            extra: impl Fn(u64) -> Duration,
        ) -> (Vec<Frame>, Vec<Duration>) {
            let mut rng = 0x0d71_f700_u64;
            let mut free_at = Duration::ZERO;
            let mut host = Vec::new();
            let frames = (0..108_000u64)
                .map(|i| {
                    rng = rng
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let t = capture(i);
                    let late = if i % 2910 == 1455 {
                        Duration::from_millis(300)
                    } else {
                        Duration::from_micros(10_000 + (rng >> 33) % 5_000)
                    };
                    let delivery = extra(i);
                    let handed_over = t + late + delivery;
                    let waited = handed_over >= free_at;
                    let wall = handed_over.max(free_at);
                    free_at = wall
                        + if i % 9000 == 4500 {
                            Duration::from_millis(1500)
                        } else {
                            Duration::ZERO
                        };
                    host.push(t);
                    Frame {
                        waited,
                        ..frame(secs(t.as_secs_f64() * (1.0 + rate)), wall)
                    }
                })
                .collect();
            (frames, host)
        }

        fn worst_error_ms(output: &[Duration], host: &[Duration]) -> f64 {
            let offset = |i: usize| output[i].as_secs_f64() - host[i].as_secs_f64();
            let reference = offset(90);
            (90..output.len())
                .map(|i| ((offset(i) - reference) * 1000.0).abs())
                .fold(0.0, f64::max)
        }

        #[test]
        fn drifting_device_clock_stays_on_the_host_timeline() {
            for (rate, limit_ms) in [(-0.01, 50.0), (-0.001, 30.0), (0.001, 30.0), (0.01, 50.0)] {
                let (frames, host) = hour_of_frames(rate);
                let (output, tracker) = run(&frames);
                let worst = worst_error_ms(&output, &host);
                println!("clock rate {rate:+}: worst error {worst:.1} ms");
                assert!(
                    worst <= limit_ms,
                    "rate {rate}: {worst:.1} ms off the host timeline"
                );
                assert!(output.windows(2).all(|pair| pair[1] >= pair[0]));
                assert!(tracker.clock_drift.engaged);
            }
        }

        #[test]
        fn host_clock_hour_with_stalls_keeps_exact_capture_times() {
            let (frames, _) = hour_of_frames(0.0);
            let (output, tracker) = run(&frames);
            assert_on_capture_time(&frames, &output);
            assert!(!tracker.clock_drift.engaged);
            assert_eq!(tracker.clock_drift.correction_ns, 0);
        }

        #[test]
        fn delivery_delay_step_on_the_host_clock_is_not_drift() {
            // From minute 10 to minute 12 every frame is handed over 200 ms
            // later, then delivery recovers.
            let (frames, _) = hour_of_frames_with_delivery(0.0, |i| {
                if (18_000..21_600).contains(&i) {
                    Duration::from_millis(200)
                } else {
                    Duration::ZERO
                }
            });
            let (output, tracker) = run(&frames);
            assert_on_capture_time(&frames, &output);
            assert!(!tracker.clock_drift.engaged);
            assert_eq!(tracker.clock_drift.correction_ns, 0);
        }

        #[test]
        fn drift_with_a_delivery_delay_step_stays_on_the_host_timeline() {
            for rate in [-0.01, 0.01] {
                let (frames, host) = hour_of_frames_with_delivery(rate, |i| {
                    if (36_000..54_000).contains(&i) {
                        Duration::from_millis(200)
                    } else {
                        Duration::ZERO
                    }
                });
                let (output, _) = run(&frames);
                let worst = worst_error_ms(&output, &host);
                println!("clock rate {rate:+} with a delivery step: worst error {worst:.1} ms");
                assert!(
                    worst <= 50.0,
                    "rate {rate}: {worst:.1} ms off the host timeline"
                );
            }
        }

        #[test]
        fn repeated_delivery_changes_keep_the_clock_drift() {
            // Delivery is 200 ms slower for 2 minutes out of every 4, all hour.
            let toggling = |i: u64| {
                if (i / 3600) % 2 == 1 {
                    Duration::from_millis(200)
                } else {
                    Duration::ZERO
                }
            };
            for (rate, limit_ms) in [(-0.01, 50.0), (-0.001, 30.0), (0.001, 30.0), (0.01, 50.0)] {
                let (frames, host) = hour_of_frames_with_delivery(rate, toggling);
                let (output, _) = run(&frames);
                let worst = worst_error_ms(&output, &host);
                println!(
                    "clock rate {rate:+} with repeated delivery changes: worst error {worst:.1} ms"
                );
                assert!(
                    worst <= limit_ms,
                    "rate {rate}: {worst:.1} ms off the host timeline"
                );
            }
            let (frames, _) = hour_of_frames_with_delivery(0.0, toggling);
            let (output, tracker) = run(&frames);
            assert_on_capture_time(&frames, &output);
            assert!(!tracker.clock_drift.engaged);
        }

        #[test]
        fn runaway_source_stays_bounded_and_monotonic() {
            let frames: Vec<Frame> = (0..1800u64)
                .map(|i| {
                    frame(
                        secs(i as f64 / FPS * 1.005),
                        capture(i) + Duration::from_millis(5),
                    )
                })
                .collect();
            let (output, _) = run(&frames);
            for (i, (f, out)) in frames.iter().zip(&output).enumerate() {
                assert!(*out <= f.wall + secs(VIDEO_WALL_CLOCK_TOLERANCE_SECS));
                if i > 0 {
                    assert!(*out >= output[i - 1]);
                }
            }
            let last = output.last().unwrap().as_secs_f64();
            let wall = frames.last().unwrap().wall.as_secs_f64();
            assert!((last - wall).abs() < 0.2, "{last:.3} vs wall {wall:.3}");
        }

        #[test]
        fn stale_capture_time_falls_back_to_the_wall_clock() {
            // A static screen from frame 120 to 179; the first frame after it
            // arrives on time but carries a capture time 1.83 s too old.
            let latency = Duration::from_millis(15);
            let mut frames: Vec<Frame> = (0..240u64)
                .filter(|i| !(120..180).contains(i))
                .map(|i| frame(capture(i), capture(i) + latency))
                .collect();
            let first_after = frames
                .iter()
                .position(|f| f.capture == capture(180))
                .unwrap();
            frames[first_after].capture = capture(180).saturating_sub(Duration::from_millis(1830));
            let (output, _) = run(&frames);
            assert!(
                output[first_after].abs_diff(capture(180)) <= EXACT,
                "stamped {:?}, the frame was handed over at {:?}",
                output[first_after],
                capture(180)
            );
            assert_eq!(output[first_after], legacy(&frames)[first_after]);
            for (f, out) in frames.iter().zip(&output).skip(first_after + 1) {
                assert!(out.abs_diff(f.capture) <= EXACT);
            }
        }

        #[test]
        fn late_hand_off_in_a_steady_stream_keeps_capture_times() {
            // The source stalls for 0.9 s at frame 150 and then hands over the
            // frames it captured meanwhile in a burst, all with correct
            // capture times. Only the first of the burst found the loop idle.
            let stall_end = capture(150) + Duration::from_millis(900);
            let frames: Vec<Frame> = (0..240u64)
                .map(|i| {
                    let handed_over =
                        (capture(i) + Duration::from_millis(15)).max(if (150..177).contains(&i) {
                            stall_end
                        } else {
                            Duration::ZERO
                        });
                    Frame {
                        waited: !(151..177).contains(&i),
                        ..frame(capture(i), handed_over)
                    }
                })
                .collect();
            let (output, _) = run(&frames);
            assert_on_capture_time(&frames, &output);
        }

        #[test]
        fn late_delivery_after_a_static_screen_is_stamped_no_later_than_before() {
            // The capture service stalls: the first frame after a static screen
            // is handed over 0.9 s after its correct capture time, followed by
            // a burst of frames queued behind it. Indistinguishable from a stale
            // timestamp, so it gets its hand-off as the old stamping did, never
            // later than that, and the burst stays monotonic.
            let latency = Duration::from_millis(15);
            let stall_end = capture(180) + Duration::from_millis(900);
            let frames: Vec<Frame> = (0..260u64)
                .filter(|i| !(120..180).contains(i))
                .map(|i| {
                    let handed_over = (capture(i) + latency).max(if (180..207).contains(&i) {
                        stall_end
                    } else {
                        Duration::ZERO
                    });
                    Frame {
                        waited: !(181..207).contains(&i),
                        ..frame(capture(i), handed_over)
                    }
                })
                .collect();
            let (output, _) = run(&frames);
            let old = legacy(&frames);
            let first_after = frames
                .iter()
                .position(|f| f.capture == capture(180))
                .unwrap();
            assert!(output[first_after].abs_diff(stall_end.saturating_sub(latency)) <= EXACT);
            for (i, out) in output.iter().enumerate() {
                assert!(*out <= old[i] + EXACT, "frame {i} later than the old stamp");
                if i > 0 {
                    assert!(*out >= output[i - 1]);
                }
            }
            let resumed = frames
                .iter()
                .position(|f| f.capture == capture(220))
                .unwrap();
            for (f, out) in frames.iter().zip(&output).skip(resumed) {
                assert!(out.abs_diff(f.capture) <= EXACT);
            }
        }

        #[test]
        fn stale_capture_time_after_a_static_screen_is_stamped_from_its_hand_off() {
            // Static screen from frame 120 to 179; the first frame after it is
            // handed over on time but carries a capture time 229 ms too old.
            let latency = Duration::from_millis(15);
            let mut frames: Vec<Frame> = (0..240u64)
                .filter(|i| !(120..180).contains(i))
                .map(|i| frame(capture(i), capture(i) + latency))
                .collect();
            let first_after = frames
                .iter()
                .position(|f| f.capture == capture(180))
                .unwrap();
            frames[first_after].capture = capture(180).saturating_sub(Duration::from_millis(229));
            let (output, _) = run(&frames);
            assert!(
                output[first_after].abs_diff(capture(180)) <= EXACT,
                "stamped {:?}, captured at {:?}",
                output[first_after],
                capture(180)
            );
            for (f, out) in frames.iter().zip(&output).skip(first_after + 1) {
                assert!(out.abs_diff(f.capture) <= EXACT);
            }
        }

        #[test]
        fn mux_stall_beyond_the_bound_keeps_queued_frames_on_capture_time() {
            // Sending frame 150 to the muxer blocks for 1.5 s; everything
            // captured meanwhile queues behind the loop, so no frame is handed
            // to an idle loop late and every frame keeps its capture time.
            let mut free_at = Duration::ZERO;
            let frames: Vec<Frame> = (0..300u64)
                .map(|i| {
                    let handed_over = capture(i) + Duration::from_millis(10);
                    let waited = handed_over >= free_at;
                    let wall = handed_over.max(free_at);
                    free_at = wall + if i == 150 { secs(1.5) } else { Duration::ZERO };
                    Frame {
                        waited,
                        ..frame(capture(i), wall)
                    }
                })
                .collect();
            assert!(frames[151..190].iter().all(|f| !f.waited));
            assert!(frames[151].wall.saturating_sub(frames[151].capture) > secs(1.4));
            let (output, _) = run(&frames);
            assert_on_capture_time(&frames, &output);
        }

        #[test]
        fn backward_capture_time_is_clamped_to_the_previous_frame() {
            let mut frames = processed(120, |_| Duration::from_millis(10));
            let last = frames.last().unwrap();
            let (capture_back, wall) = (
                last.capture.saturating_sub(Duration::from_millis(5)),
                last.wall,
            );
            frames.push(frame(capture_back, wall + Duration::from_millis(33)));
            let (output, _) = run(&frames);
            assert_eq!(output[120], output[119]);
        }

        #[test]
        fn system_time_keeps_the_wall_clock_path() {
            let frames = processed(200, |i| Duration::from_millis(5 + (i % 9) * 10));
            let mut tracker = VideoDriftTracker::new();
            let output: Vec<Duration> = frames
                .iter()
                .map(|f| {
                    calculate_video_timestamp(
                        &mut tracker,
                        Timestamp::SystemTime(std::time::SystemTime::now()),
                        f.capture,
                        f.capture,
                        f.wall,
                        false,
                    )
                })
                .collect();
            assert_eq!(output, legacy(&frames));
        }

        // The full chain (source remap, anomaly tracker, drift tracker) against
        // the sample-counted audio leg, with processing delays and a stall on the
        // anchor frame: a flash and its co-timed beep land on the same PTS.
        #[test]
        fn flash_and_beep_stay_aligned_under_processing_delays() {
            let timestamps = Timestamps::now();
            let master = MasterClock::new(timestamps, 48_000);
            let mut source = SourceClockState::new("video");
            #[cfg(target_os = "macos")]
            {
                source = source.detecting_skipped_frames();
            }
            let mut anomaly = TimestampAnomalyTracker::new("video");
            let mut drift = VideoDriftTracker::new();
            let startup = Duration::from_millis(400);
            let frames = processed(1200, |i| match i {
                60 => Duration::from_millis(900),
                _ if i % 37 == 0 => Duration::from_millis(250),
                _ => Duration::from_millis(3 + (i * 31) % 20),
            });
            for (i, f) in frames.iter().enumerate() {
                let timestamp = Timestamp::Instant(timestamps.instant() + startup + f.capture);
                let remap =
                    remap_video_timestamp(&mut source, &master, timestamp, 1_000_000_000 / 30);
                let wall = startup + f.wall;
                let raw = anomaly
                    .process_timestamp(
                        Timestamp::Instant(timestamps.instant() + remap.duration()),
                        timestamps,
                        wall,
                    )
                    .unwrap();
                drift.defer_anchor(source.lag_pending() || source.off_source_time());
                let pts = calculate_video_timestamp(
                    &mut drift,
                    timestamp,
                    raw,
                    capture_elapsed(remap.raw_ns, Duration::ZERO),
                    wall,
                    anomaly.take_resync_flag()
                        || matches!(remap.outcome, SourceClockOutcome::HardReset),
                );
                let mut audio = AudioTimestampGenerator::new(48_000);
                let samples = (f.capture.as_secs_f64() * 48_000.0).round() as u64;
                if samples > 0 {
                    audio.next_timestamp(samples);
                }
                let beep = audio.next_timestamp(0);
                assert!(
                    pts.abs_diff(beep) < Duration::from_millis(1),
                    "frame {i}: video {pts:?} vs beep {beep:?}"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod video_cadence {
        use super::*;

        fn chain(samples: &[(u64, u64)], nominal: u64) -> Vec<Duration> {
            let timestamps = Timestamps::now();
            let master = MasterClock::new(timestamps, 48_000);
            let mut source = SourceClockState::new("video-cadence");
            let mut anomaly = TimestampAnomalyTracker::new("video-cadence");
            let mut drift = VideoDriftTracker::new();
            samples
                .iter()
                .map(|&(elapsed, paused)| {
                    let remap = remap_video_timestamp(
                        &mut source,
                        &master,
                        Timestamp::Instant(timestamps.instant() + Duration::from_nanos(elapsed)),
                        nominal,
                    );
                    let content = remap
                        .duration()
                        .saturating_sub(Duration::from_nanos(paused));
                    let wall =
                        Duration::from_nanos(elapsed).saturating_sub(Duration::from_nanos(paused));
                    let adjusted = anomaly
                        .process_timestamp(
                            Timestamp::Instant(timestamps.instant() + content),
                            timestamps,
                            wall,
                        )
                        .unwrap();
                    calculate_video_timestamp(
                        &mut drift,
                        Timestamp::Instant(timestamps.instant() + Duration::from_nanos(elapsed)),
                        adjusted,
                        adjusted,
                        wall,
                        anomaly.take_resync_flag()
                            || matches!(remap.outcome, SourceClockOutcome::HardReset),
                    )
                })
                .collect()
        }

        #[tokio::test]
        async fn first_video_gate_keeps_existing_audio_anchor() {
            let timestamps = Timestamps::now();
            let master = MasterClock::new(timestamps, 48_000);
            let timestamp = Timestamp::Instant(timestamps.instant() + Duration::from_millis(50));
            let mut video = SourceClockState::new("video");
            let mut legacy = SourceClockState::new("legacy");
            let first = remap_video_timestamp(&mut video, &master, timestamp, 33_333_333);
            let original = legacy.remap(&master, timestamp, 33_333_333);
            let gate = VideoStartGate::new();
            gate.publish(first.master_ns);
            assert_eq!(
                gate.wait_with_timeout(VIDEO_START_GATE_TIMEOUT).await,
                Some(original.master_ns)
            );
        }

        #[test]
        fn recorded_gap_stays_below_fifty_ms_through_video_chain() {
            let samples = [
                46154413, 65568721, 110897087, 132556133, 194257322, 210630064, 295866539,
                331422825, 358539718, 391572010, 419586633, 463879066, 472447881, 513265949,
                553800082, 612231200, 659399095,
            ]
            .map(|raw| (raw, 0));
            let output = chain(&samples, 33_333_333);
            assert_eq!(output[0], Duration::ZERO);
            let gap = output[16].saturating_sub(output[15]);
            assert!(gap.as_nanos().abs_diff(47_167_895) <= 2);
            assert!(gap < Duration::from_millis(50));
        }

        #[test]
        fn per_frame_cadence_survives_full_video_chain() {
            for nominal in [24, 30, 60] {
                for actual in [10, 15, 20, 24, 25, 30, 48, 60, 90, 120, 240, 500, 1000] {
                    let samples: Vec<_> = (0..(actual * 5))
                        .map(|frame| (frame * 1_000_000_000 / actual, 0))
                        .collect();
                    let output = chain(&samples, 1_000_000_000 / nominal);
                    for (source, mapped) in samples.windows(2).zip(output.windows(2)) {
                        let expected = source[1].0 - source[0].0;
                        assert!(mapped[1] >= mapped[0]);
                        assert!(
                            mapped[1]
                                .saturating_sub(mapped[0])
                                .as_nanos()
                                .abs_diff(u128::from(expected))
                                <= 2
                        );
                    }
                }
            }
        }

        #[test]
        fn pause_subtraction_preserves_first_anchor_and_resumed_cadence() {
            let samples = [
                (40_000_000, 0),
                (73_000_000, 0),
                (106_000_000, 0),
                (439_000_000, 300_000_000),
                (472_000_000, 300_000_000),
            ];
            let output = chain(&samples, 33_333_333);
            assert_eq!(output[0], Duration::ZERO);
            for pair in output.windows(2) {
                assert!(
                    pair[1]
                        .saturating_sub(pair[0])
                        .as_nanos()
                        .abs_diff(33_000_000)
                        <= 2
                );
            }
        }

        #[test]
        fn backward_input_and_real_gap_do_not_manufacture_cadence() {
            let samples = [
                (0, 0),
                (100_000_000, 0),
                (90_000_000, 0),
                (110_000_000, 0),
                (510_000_000, 0),
            ];
            let output = chain(&samples, 33_333_333);
            assert!(output.windows(2).all(|pair| pair[1] >= pair[0]));
            assert_eq!(output[2], output[1]);
            assert!(
                output[4]
                    .saturating_sub(output[3])
                    .as_nanos()
                    .abs_diff(400_000_000)
                    <= 2
            );
        }
    }

    mod shared_pause_state {
        use super::*;

        #[test]
        fn wall_clock_pause_counts_pauses_no_frame_observed() {
            let pause = SharedWallClockPause::new(Arc::new(AtomicBool::new(false)));
            let start = Instant::now();
            pause.set_paused_at(true, start);
            pause.set_paused_at(false, start + Duration::from_millis(300));
            assert_eq!(pause.total_pause_duration(), Duration::from_millis(300));
            assert_eq!(
                pause.captured_pause_duration(start + Duration::from_secs(1)),
                Duration::from_millis(300)
            );
            assert_eq!(pause.check(), (false, Duration::from_millis(300)));
            pause.set_paused_at(true, start + Duration::from_secs(1));
            assert!(pause.check().0);
            pause.set_paused_at(false, start + Duration::from_millis(1_200));
            assert_eq!(pause.check(), (false, Duration::from_millis(500)));
        }

        fn frame_ts(index: u64) -> Duration {
            Duration::from_nanos(index * 33_333_333 + 400)
        }

        #[test]
        fn pause_resume_produces_strictly_forward_timeline() {
            let flag = Arc::new(AtomicBool::new(false));
            let pause = SharedPauseState::new(flag.clone());

            let mut sent: Vec<Duration> = Vec::new();
            for i in 0..10 {
                sent.push(pause.adjust(frame_ts(i)).unwrap().unwrap());
            }

            flag.store(true, Ordering::Release);
            for i in 10..40 {
                assert_eq!(
                    pause.adjust(frame_ts(i)).unwrap(),
                    None,
                    "paused frames must be swallowed"
                );
            }
            flag.store(false, Ordering::Release);

            for i in 40..60 {
                sent.push(pause.adjust(frame_ts(i)).unwrap().unwrap());
            }

            for pair in sent.windows(2) {
                assert!(
                    pair[1] > pair[0],
                    "adjusted timeline must be strictly forward, found {:?} then {:?}",
                    pair[0],
                    pair[1]
                );
            }

            let resume_step = sent[10].saturating_sub(sent[9]);
            assert_eq!(
                resume_step,
                frame_ts(10).saturating_sub(frame_ts(9)),
                "the pause span must be excised: the first resumed frame continues one \
                 normal frame step after the last sent frame"
            );
        }

        #[test]
        fn pause_with_no_frames_is_a_noop() {
            let flag = Arc::new(AtomicBool::new(false));
            let pause = SharedPauseState::new(flag.clone());

            assert_eq!(
                pause.adjust(frame_ts(0)).unwrap(),
                Some(frame_ts(0)),
                "no pause yet, passthrough"
            );

            flag.store(true, Ordering::Release);
            flag.store(false, Ordering::Release);

            assert_eq!(
                pause.adjust(frame_ts(1)).unwrap(),
                Some(frame_ts(1)),
                "a pause window with no swallowed frames must not shift the timeline"
            );
        }

        #[test]
        fn repeated_pause_cycles_accumulate_offsets() {
            let flag = Arc::new(AtomicBool::new(false));
            let pause = SharedPauseState::new(flag.clone());

            let _ = pause.adjust(Duration::from_secs(1)).unwrap();

            flag.store(true, Ordering::Release);
            assert_eq!(pause.adjust(Duration::from_secs(2)).unwrap(), None);
            flag.store(false, Ordering::Release);
            let after_first = pause.adjust(Duration::from_secs(5)).unwrap().unwrap();
            assert_eq!(after_first, Duration::from_secs(2));

            flag.store(true, Ordering::Release);
            assert_eq!(pause.adjust(Duration::from_secs(6)).unwrap(), None);
            flag.store(false, Ordering::Release);
            let after_second = pause.adjust(Duration::from_secs(10)).unwrap().unwrap();
            assert_eq!(
                after_second,
                Duration::from_secs(3),
                "both pause spans must stay excised: 10s - (5s-2s) - (10s-6s) = 3s"
            );
        }

        #[test]
        fn resume_with_backwards_timestamp_does_not_panic_or_stall() {
            let flag = Arc::new(AtomicBool::new(false));
            let pause = SharedPauseState::new(flag.clone());

            let _ = pause.adjust(Duration::from_secs(2)).unwrap();

            flag.store(true, Ordering::Release);
            assert_eq!(pause.adjust(Duration::from_secs(3)).unwrap(), None);
            flag.store(false, Ordering::Release);

            let adjusted = pause.adjust(Duration::from_secs(1)).unwrap();
            assert_eq!(
                adjusted,
                Some(Duration::from_secs(1)),
                "a backwards resume timestamp is treated as zero pause delta"
            );

            let next = pause.adjust(Duration::from_secs(4)).unwrap();
            assert_eq!(
                next,
                Some(Duration::from_secs(4)),
                "the timeline keeps flowing after the anomaly"
            );
        }
    }

    mod audio_timestamp_generator {
        use super::*;

        #[test]
        fn first_timestamp_is_zero() {
            let mut generator = AudioTimestampGenerator::new(48000);
            let result = generator.next_timestamp(960);
            assert_eq!(
                result,
                Duration::ZERO,
                "First frame should have 0s timestamp"
            );
        }

        #[test]
        fn tracks_samples_correctly() {
            let mut generator = AudioTimestampGenerator::new(48000);
            generator.next_timestamp(960);
            assert_eq!(
                generator.total_samples, 960,
                "Should track samples after first call"
            );

            generator.next_timestamp(960);
            assert_eq!(generator.total_samples, 1920, "Should accumulate samples");
        }

        #[test]
        fn calculates_timestamp_from_samples() {
            let sample_rate = 48000;
            let mut generator = AudioTimestampGenerator::new(sample_rate);
            let samples_per_frame = 960;

            generator.next_timestamp(samples_per_frame);
            let second = generator.next_timestamp(samples_per_frame);

            let expected_secs = samples_per_frame as f64 / sample_rate as f64;
            assert!(
                (second.as_secs_f64() - expected_secs).abs() < 0.0001,
                "Expected {expected_secs:.6}s, got {:.6}s",
                second.as_secs_f64()
            );
        }

        #[test]
        fn continuous_timestamps_no_gaps() {
            let sample_rate = 48000;
            let mut generator = AudioTimestampGenerator::new(sample_rate);
            let samples_per_frame = 960;

            let mut last_timestamp = Duration::ZERO;
            for i in 0..100 {
                let result = generator.next_timestamp(samples_per_frame);
                if i > 0 {
                    let gap = result.as_secs_f64() - last_timestamp.as_secs_f64();
                    let expected_gap = samples_per_frame as f64 / sample_rate as f64;
                    assert!(
                        (gap - expected_gap).abs() < 0.0001,
                        "Gap between frames should be {expected_gap:.6}s, got {gap:.6}s at frame {i}"
                    );
                }
                last_timestamp = result;
            }
        }

        #[test]
        fn handles_variable_frame_sizes() {
            let sample_rate = 48000;
            let mut generator = AudioTimestampGenerator::new(sample_rate);

            generator.next_timestamp(480);
            let second = generator.next_timestamp(960);
            let third = generator.next_timestamp(1920);

            let expected_second = 480.0 / sample_rate as f64;
            let expected_third = (480.0 + 960.0) / sample_rate as f64;

            assert!(
                (second.as_secs_f64() - expected_second).abs() < 0.0001,
                "Second timestamp: expected {expected_second:.6}s, got {:.6}s",
                second.as_secs_f64()
            );
            assert!(
                (third.as_secs_f64() - expected_third).abs() < 0.0001,
                "Third timestamp: expected {expected_third:.6}s, got {:.6}s",
                third.as_secs_f64()
            );
        }

        #[test]
        fn simulates_long_recording() {
            let sample_rate = 48000;
            let mut generator = AudioTimestampGenerator::new(sample_rate);
            let samples_per_frame = 960u64;
            let frames_per_second = sample_rate as u64 / samples_per_frame;
            let duration_secs = 3600u64;
            let total_frames = frames_per_second * duration_secs;

            let mut last_timestamp = Duration::ZERO;
            for _ in 0..total_frames {
                last_timestamp = generator.next_timestamp(samples_per_frame);
            }

            let expected_secs =
                ((total_frames - 1) * samples_per_frame) as f64 / sample_rate as f64;
            assert!(
                (last_timestamp.as_secs_f64() - expected_secs).abs() < 0.001,
                "After 1 hour: expected {expected_secs:.3}s, got {:.3}s",
                last_timestamp.as_secs_f64()
            );
            assert_eq!(
                generator.total_samples,
                total_frames * samples_per_frame,
                "Total samples should equal total_frames * samples_per_frame"
            );
        }
    }

    mod audio_gap_tracker {
        use super::*;

        #[test]
        fn clamps_spurious_timestamp_jump_to_wall_clock_elapsed() {
            let timestamps = Timestamps::now();
            let first_ts = Timestamp::Instant(timestamps.instant());
            let first_wall_clock = Instant::now();
            let mut tracker = AudioGapTracker::new(false, timestamps);

            tracker.mark_started(first_ts, first_wall_clock);

            let gap = tracker
                .detect_gap(
                    Timestamp::Instant(timestamps.instant() + Duration::from_secs(2)),
                    Duration::from_millis(40),
                    Duration::ZERO,
                    first_wall_clock + Duration::from_millis(140),
                )
                .expect("wall-clock-bounded drift should still exceed wired gap threshold");

            assert!(
                gap < Duration::from_millis(250),
                "spurious 2s device timestamp jump should not insert a full capped gap"
            );
            assert!(gap >= Duration::from_millis(190));
        }

        #[test]
        fn wall_clock_confirmed_stall_inserts_full_gap() {
            let timestamps = Timestamps::now();
            let first_ts = Timestamp::Instant(timestamps.instant());
            let first_wall_clock = Instant::now();
            let mut tracker = AudioGapTracker::new(false, timestamps);

            tracker.mark_started(first_ts, first_wall_clock);

            let gap = tracker
                .detect_gap(
                    Timestamp::Instant(timestamps.instant() + Duration::from_millis(1500)),
                    Duration::from_millis(40),
                    Duration::ZERO,
                    first_wall_clock + Duration::from_millis(1500),
                )
                .expect("wall-clock-confirmed stall should insert silence");

            // The full wall-clock-validated gap is inserted; truncating it
            // would place post-gap audio too early.
            assert_eq!(gap, Duration::from_millis(1460));
        }

        #[test]
        fn long_dead_zone_inserts_full_gap_in_one_detection() {
            // WASAPI loopback delivers nothing while the system is silent; a
            // frame arriving after a long dead zone must account for the
            // whole stretch at once so its content lands at capture time.
            let timestamps = Timestamps::now();
            let first_ts = Timestamp::Instant(timestamps.instant());
            let first_wall_clock = Instant::now();
            let mut tracker = AudioGapTracker::new(false, timestamps);

            tracker.mark_started(first_ts, first_wall_clock);

            let gap = tracker
                .detect_gap(
                    Timestamp::Instant(timestamps.instant() + Duration::from_secs(30)),
                    Duration::from_secs(2),
                    Duration::ZERO,
                    first_wall_clock + Duration::from_secs(30),
                )
                .expect("dead zone should insert silence");

            assert_eq!(gap, Duration::from_secs(28));
        }

        /// Overlap as measured before the bound moved to the first frame's
        /// capture: the same bounded capture time the gap path still uses.
        fn overlap_bounded_from_first_delivery(
            tracker: &AudioGapTracker,
            frame_ts: Timestamp,
            sample_based_elapsed: Duration,
            total_pause_duration: Duration,
            wall_clock: Instant,
        ) -> Duration {
            let capture = tracker
                .capture_elapsed(frame_ts, total_pause_duration, wall_clock)
                .unwrap();
            if sample_based_elapsed <= capture.saturating_add(AUDIO_OVERLAP_TOLERANCE) {
                Duration::ZERO
            } else {
                sample_based_elapsed.saturating_sub(capture)
            }
        }

        // Against the previous bound: overlap never grows, it is identical to
        // the nanosecond whenever the previous bound did not bind (so any
        // recording that kept every sample is unchanged), and for stamps that
        // are not in the future of their delivery it is pure capture overlap.
        #[test]
        fn overlap_never_exceeds_the_first_delivery_bound() {
            let mut state = 0x9e37_79b9_7f4a_7c15_u64;
            let mut next = move |range_ms: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                Duration::from_micros(state % (range_ms * 1_000 + 1))
            };

            let base = Duration::from_secs(5);
            let mut differed = 0;
            for _ in 0..200_000 {
                let timestamps = Timestamps::now();
                let at = |offset: Duration| Timestamp::Instant(timestamps.instant() + offset);
                let first_capture = base + next(2_000);
                let first_wall = (first_capture + next(1_500)).saturating_sub(next(50));
                let capture = (first_capture + next(10_000)).saturating_sub(next(500));
                let wall = first_wall + next(10_000);
                let pause = if next(1) < Duration::from_micros(500) {
                    Duration::ZERO
                } else {
                    next(1_000)
                };
                let sample_based = next(12_000);

                let mut tracker = AudioGapTracker::new(false, timestamps);
                tracker.mark_started(at(first_capture), timestamps.instant() + first_wall);

                let new = tracker
                    .detect_overlap(
                        at(capture),
                        sample_based,
                        pause,
                        timestamps.instant() + wall,
                    )
                    .unwrap_or_default();
                let old = overlap_bounded_from_first_delivery(
                    &tracker,
                    at(capture),
                    sample_based,
                    pause,
                    timestamps.instant() + wall,
                );
                assert!(new <= old, "overlap grew: {new:?} > {old:?}");

                let raw_capture = tracker
                    .bounded_capture_elapsed(
                        at(capture),
                        pause,
                        timestamps.instant() + wall,
                        Duration::MAX,
                    )
                    .unwrap();
                let old_capture = tracker
                    .capture_elapsed(at(capture), pause, timestamps.instant() + wall)
                    .unwrap();
                if old_capture == raw_capture {
                    assert_eq!(new, old, "unbound case changed");
                } else if new != old {
                    differed += 1;
                }

                if capture <= wall {
                    let raw_overlap = sample_based.saturating_sub(raw_capture);
                    let expected = if raw_overlap > AUDIO_OVERLAP_TOLERANCE {
                        raw_overlap
                    } else {
                        Duration::ZERO
                    };
                    assert_eq!(new, expected, "a truthful stamp was bounded");
                }
            }
            assert!(differed > 0, "the generator must reach the changed cases");
        }

        #[test]
        fn gap_summary_counts_only_early_whole_frame_drops_as_startup() {
            let mut tracker = AudioGapTracker::new(false, Timestamps::now());

            tracker.record_overlap(Duration::from_millis(35), true, 0);
            tracker.record_overlap(Duration::from_millis(35), true, 1);
            tracker.record_overlap(Duration::from_millis(35), true, 2);
            tracker.record_overlap(
                Duration::from_millis(35),
                true,
                STARTUP_OVERLAP_DROP_FRAME_COUNT,
            );
            tracker.record_overlap(Duration::from_millis(35), true, 50);
            tracker.record_overlap(Duration::from_millis(10), false, 1);

            let summary = tracker.gap_summary();
            assert_eq!(summary.startup_overlap_drops, 3);
            assert_eq!(summary.startup_overlap_trimmed_ms, 35 * 3 + 10);
            assert_eq!(summary.overlap_dropped_frames, 5);
            assert_eq!(summary.total_overlap_trimmed_ms, 35 * 5 + 10);
        }
    }

    mod clip_to_capture_time {
        use super::super::*;

        fn frame_at(timestamps: Timestamps, millis: u64) -> AudioFrame {
            AudioFrame::new(
                AudioMixer::INFO.wrap_frame(&vec![0; 960 * 8]),
                Timestamp::Instant(timestamps.instant() + Duration::from_millis(millis)),
            )
        }

        #[test]
        fn keeps_only_samples_captured_before_stop() {
            let timestamps = Timestamps::now();
            let stop = timestamps.instant() + Duration::from_millis(110);
            let clipped = clip_to_capture_time(frame_at(timestamps, 100), timestamps, stop);
            assert_eq!(clipped.unwrap().inner.samples(), 480);
            let whole = clip_to_capture_time(frame_at(timestamps, 50), timestamps, stop);
            assert_eq!(whole.unwrap().inner.samples(), 960);
            assert!(clip_to_capture_time(frame_at(timestamps, 110), timestamps, stop).is_none());
        }
    }

    mod audio_tail_padding {
        use super::*;

        #[test]
        fn no_padding_when_audio_reaches_target() {
            assert_eq!(
                audio_tail_padding_duration(Duration::from_millis(500), Duration::from_millis(500)),
                Duration::ZERO
            );
            assert_eq!(
                audio_tail_padding_duration(Duration::from_millis(600), Duration::from_millis(500)),
                Duration::ZERO
            );
        }

        #[test]
        fn pads_short_tail_gap() {
            assert_eq!(
                audio_tail_padding_duration(
                    Duration::from_millis(20_621),
                    Duration::from_millis(20_758),
                ),
                Duration::from_millis(137)
            );
        }

        #[test]
        fn fills_long_tail_gap_completely() {
            // A track whose source stopped delivering long before the stop
            // point is padded to the full track-relative target so it spans
            // the recording (the old 300ms cap left such tracks short).
            assert_eq!(
                audio_tail_padding_duration(Duration::from_millis(100), Duration::from_secs(2)),
                Duration::from_millis(1900)
            );
        }
    }

    #[cfg(target_os = "linux")]
    mod capture_instant_timeline {
        use super::*;

        fn ns(value: u64) -> Duration {
            Duration::from_nanos(value)
        }

        fn frame_timestamp() -> Timestamp {
            Timestamp::Instant(Instant::now())
        }

        fn calculate(
            tracker: &mut VideoDriftTracker,
            source: u64,
            wall: u64,
            discontinuity: bool,
        ) -> Duration {
            calculate_video_timestamp(
                tracker,
                frame_timestamp(),
                ns(source),
                ns(source),
                ns(wall),
                discontinuity,
            )
        }

        #[test]
        fn native_ordinal_133_preserves_capture_interval_after_warmup() {
            let samples: &[(u64, u64)] = &[
                (0, 95682793),
                (27114964, 147244255),
                (60160557, 199388240),
                (123221877, 206342290),
                (152789024, 239281720),
                (232599956, 333259377),
                (295278757, 372096844),
                (327645815, 404019663),
                (346693336, 438355353),
                (390125563, 463239050),
                (461444811, 523692693),
                (496175220, 556146493),
                (522173230, 573227922),
                (547810413, 613717485),
                (599483227, 662648900),
                (622143716, 683799166),
                (653322178, 704266328),
                (677965580, 729287177),
                (743925832, 817289105),
                (765119259, 835720492),
                (800035952, 861270203),
                (854691131, 952278456),
                (892577468, 977307886),
                (925267593, 999309140),
                (949152808, 1017310478),
                (1006483464, 1066060480),
                (1030563143, 1100737517),
                (1087435730, 1144289057),
                (1101814640, 1191294860),
                (1142833915, 1217268250),
                (1171564664, 1225892757),
                (1215798278, 1296271844),
                (1276981397, 1341417948),
                (1309165232, 1364655229),
                (1329230154, 1404836225),
                (1393693885, 1475283205),
                (1406446130, 1493856875),
                (1460256350, 1512827414),
                (1486213959, 1542133916),
                (1512645240, 1560280748),
                (1571202683, 1644421532),
                (1613713459, 1673917608),
                (1642606942, 1718293675),
                (1678478526, 1745523622),
                (1696749980, 1748250721),
                (1761742242, 1823933723),
                (1822251806, 1904273466),
                (1860994502, 1939526586),
                (1888123407, 1977284880),
                (1907059505, 2000275786),
                (1946012225, 2020717947),
                (2031233403, 2100269282),
                (2064926440, 2124618968),
                (2091112984, 2161949543),
                (2122543422, 2178547351),
                (2144113787, 2253263992),
                (2185788866, 2271275250),
                (2230450579, 2283847141),
                (2269112003, 2323081597),
                (2307122953, 2381987888),
                (2335732840, 2430652777),
                (2390476690, 2467268307),
                (2415113492, 2477456286),
                (2440965369, 2511142223),
                (2477442026, 2538265428),
                (2513422432, 2567814576),
                (2532149686, 2596242329),
                (2570516834, 2627255178),
                (2630242342, 2715605554),
                (2655671601, 2739268745),
                (2679498415, 2751284594),
                (2729143936, 2809405467),
                (2774166027, 2841336826),
                (2793740769, 2860534471),
                (2870112077, 2959054426),
                (2932352250, 2994701925),
                (2978563457, 3054888123),
                (3004195190, 3069118210),
                (3031165202, 3114242144),
                (3073116317, 3127275405),
                (3087138649, 3142267139),
                (3136511014, 3203722494),
                (3170114549, 3239271471),
                (3201140428, 3283541426),
                (3246395395, 3349166652),
                (3254900458, 3377959113),
                (3309141978, 3390760579),
                (3340957325, 3413324226),
                (3358433092, 3437863406),
                (3409109695, 3474602578),
                (3440375930, 3500357634),
                (3507039168, 3556797691),
                (3529418791, 3606586485),
                (3562327660, 3632263159),
                (3612599725, 3684279992),
                (3652098487, 3724271064),
                (3666758543, 3740864232),
                (3698771254, 3759100796),
                (3745137884, 3814431649),
                (3781807025, 3861222329),
                (3828330689, 3909337637),
                (3849757551, 3924938763),
                (3875883585, 3969996566),
                (3927426507, 3987524084),
                (3996114899, 4070341220),
                (4043707826, 4125770086),
                (4067699962, 4148199310),
                (4111763603, 4188502299),
                (4128373672, 4201374747),
                (4213094350, 4262705540),
                (4252122591, 4304026062),
                (4268685089, 4320207471),
                (4324275768, 4374900381),
                (4344114556, 4432277358),
                (4381189566, 4463689246),
                (4405543372, 4512288595),
                (4448678652, 4528149937),
                (4475884119, 4553694878),
                (4514765008, 4567665839),
                (4546595365, 4604550715),
                (4612707041, 4701234411),
                (4658496569, 4724579455),
                (4667576795, 4748274576),
                (4719807141, 4774989832),
                (4753114760, 4814929274),
                (4780462090, 4838286948),
                (4803455396, 4862250995),
                (4862109561, 4930871675),
                (4905776243, 4989576641),
                (4948579797, 5024259800),
                (4958297956, 5067454972),
                (5002307326, 5082842023),
                (5075126037, 5195619816),
                (5101227820, 5233440232),
                (5130159594, 5245275488),
                (5160109270, 5285294841),
                (5192822186, 5312331994),
                (5237848647, 5334840270),
                (5258351260, 5361280670),
                (5293070059, 5378075643),
                (5334731567, 5400524067),
                (5386212938, 5444750921),
                (5405893663, 5479289486),
                (5453122582, 5510267564),
                (5507043685, 5571672489),
                (5546518086, 5626289808),
                (5573929588, 5641292811),
                (5608114445, 5680287162),
                (5674838485, 5733649014),
                (5701931439, 5768001895),
                (5736228699, 5791201955),
                (5752422158, 5803592483),
                (5808328595, 5864060157),
                (5837780620, 5903265543),
                (5875250638, 5936343426),
                (5927795302, 5978633579),
                (5955926529, 6015670768),
                (5997998796, 6071906271),
                (6008695527, 6083528852),
                (6066479624, 6138095519),
                (6082278355, 6147868400),
                (6138774393, 6198932651),
                (6163215591, 6221301584),
                (6232385643, 6308320581),
                (6272067069, 6330646713),
                (6303203431, 6390131086),
            ];
            let mut candidate = VideoDriftTracker::new();
            let mut legacy = VideoDriftTracker::new();
            let mut corrected = Vec::new();
            let mut previous = Vec::new();
            for &(source, wall) in samples {
                corrected.push(calculate(&mut candidate, source, wall, false));
                previous.push(legacy.calculate_timestamp(ns(source), ns(wall)));
            }
            assert_eq!(previous[132].saturating_sub(previous[131]), ns(112_777_793));
            assert_eq!(
                corrected[132].saturating_sub(corrected[131]),
                ns(72_818_711)
            );
            for (sample, output) in samples.windows(2).zip(corrected.windows(2)) {
                assert_eq!(
                    output[1].saturating_sub(output[0]),
                    ns(sample[1].0 - sample[0].0)
                );
            }
        }

        #[test]
        fn slower_and_faster_capture_ignore_consumer_arrival_jitter() {
            for actual_fps in [10u64, 15, 20, 24, 25, 30, 48, 60, 90, 120, 240, 500, 1000] {
                let mut tracker = VideoDriftTracker::new();
                let mut previous = Duration::ZERO;
                for frame in 0..actual_fps * 6 {
                    let source = frame * 1_000_000_000 / actual_fps;
                    let delay = if frame % 7 == 0 {
                        120_000_000
                    } else {
                        10_000_000
                    };
                    let output = calculate(&mut tracker, source, source + delay, false);
                    assert_eq!(output, ns(source));
                    assert!(output >= previous);
                    previous = output;
                }
            }
        }

        #[test]
        fn duplicate_and_backstep_do_not_advance_output() {
            let mut tracker = VideoDriftTracker::new();
            for (source, wall, expected) in [
                (0, 50, 0),
                (3000, 3050, 3000),
                (3000, 3150, 3000),
                (2990, 3200, 3000),
                (3033, 3300, 3033),
            ] {
                assert_eq!(
                    calculate(&mut tracker, source * 1_000_000, wall * 1_000_000, false),
                    ns(expected * 1_000_000)
                );
            }
        }

        #[test]
        fn actual_long_gap_survives_anomaly_tracker_with_bunched_arrivals() {
            let timestamps = Timestamps::now();
            let mut anomaly = TimestampAnomalyTracker::new("capture-gap");
            let mut drift = VideoDriftTracker::new();
            for (source, wall) in [(0, 100), (3000, 7100), (7000, 7101), (7033, 7200)] {
                let timestamp =
                    Timestamp::Instant(timestamps.instant() + Duration::from_millis(source));
                let validated = anomaly
                    .process_timestamp(timestamp, timestamps, Duration::from_millis(wall))
                    .unwrap();
                assert!(!anomaly.take_resync_flag());
                assert_eq!(
                    calculate_video_timestamp(
                        &mut drift,
                        timestamp,
                        validated,
                        validated,
                        Duration::from_millis(wall),
                        false
                    ),
                    Duration::from_millis(source)
                );
            }
        }

        #[test]
        fn hard_reset_reanchors_once_then_preserves_source_intervals() {
            let epoch = Timestamps::now();
            let mut anomaly = TimestampAnomalyTracker::new("reset");
            let mut tracker = VideoDriftTracker::new();
            for (source, wall, expected, outcome) in [
                (0u64, 50u64, 0u64, SourceClockOutcome::Trusted),
                (3000, 3050, 3000, SourceClockOutcome::Trusted),
                (6050, 6050, 6000, SourceClockOutcome::HardReset),
                (6083, 6250, 6033, SourceClockOutcome::Trusted),
                (6116, 6260, 6066, SourceClockOutcome::Trusted),
            ] {
                if matches!(outcome, SourceClockOutcome::HardReset) {
                    anomaly = TimestampAnomalyTracker::new("reset");
                }
                let timestamp = Timestamp::Instant(epoch.instant() + Duration::from_millis(source));
                let wall = Duration::from_millis(wall);
                let validated = anomaly.process_timestamp(timestamp, epoch, wall).unwrap();
                let discontinuity =
                    anomaly.take_resync_flag() || matches!(outcome, SourceClockOutcome::HardReset);
                let output = calculate_video_timestamp(
                    &mut tracker,
                    timestamp,
                    validated,
                    validated,
                    wall,
                    discontinuity,
                );
                assert!(
                    output.abs_diff(Duration::from_millis(expected)) <= Duration::from_nanos(2)
                );
            }
        }

        #[test]
        fn anomaly_resync_retains_prior_output_and_resumes_content_clock() {
            let epoch = Timestamps::now();
            let mut anomaly = TimestampAnomalyTracker::new("resync");
            let mut tracker = VideoDriftTracker::new();
            for (source, wall, expected, resynced) in [
                (0u64, 50u64, 0u64, false),
                (3000, 3050, 3000, false),
                (10_000, 3090, 3040, true),
                (10_033, 3250, 3073, false),
            ] {
                let timestamp = Timestamp::Instant(epoch.instant() + Duration::from_millis(source));
                let wall = Duration::from_millis(wall);
                let validated = anomaly.process_timestamp(timestamp, epoch, wall).unwrap();
                let actual_resync = anomaly.take_resync_flag();
                assert_eq!(actual_resync, resynced);
                let output = calculate_video_timestamp(
                    &mut tracker,
                    timestamp,
                    validated,
                    validated,
                    wall,
                    actual_resync,
                );
                assert!(
                    output.abs_diff(Duration::from_millis(expected)) <= Duration::from_nanos(2)
                );
            }
        }

        #[test]
        fn initial_discontinuity_does_not_inject_startup_wait() {
            let mut tracker = VideoDriftTracker::new();
            assert_eq!(
                calculate(&mut tracker, 0, 30_000_000_000, true),
                Duration::ZERO
            );
            assert_eq!(
                calculate(&mut tracker, 33_000_000, 30_200_000_000, false),
                ns(33_000_000)
            );
        }

        #[test]
        fn pause_is_excised_before_both_clocks_and_recovery() {
            let mut tracker = VideoDriftTracker::new();
            for (source, wall, paused, expected) in [
                (0u64, 50u64, 0u64, 0u64),
                (3000, 3050, 0, 3000),
                (6033, 6200, 3000, 3033),
                (6066, 6300, 3000, 3066),
            ] {
                let source =
                    Duration::from_millis(source).saturating_sub(Duration::from_millis(paused));
                let wall =
                    Duration::from_millis(wall).saturating_sub(Duration::from_millis(paused));
                assert_eq!(
                    calculate_video_timestamp(
                        &mut tracker,
                        frame_timestamp(),
                        source,
                        source,
                        wall,
                        false
                    ),
                    Duration::from_millis(expected)
                );
            }
        }

        #[test]
        fn new_studio_segment_has_no_previous_epoch_floor() {
            let mut old = VideoDriftTracker::new();
            calculate(&mut old, 9_000_000_000, 9_050_000_000, false);
            let mut resumed = VideoDriftTracker::new();
            assert_eq!(
                calculate(&mut resumed, 0, 250_000_000, false),
                Duration::ZERO
            );
            assert_eq!(
                calculate(&mut resumed, 33_000_000, 450_000_000, false),
                ns(33_000_000)
            );
        }

        #[test]
        fn non_instant_clock_keeps_legacy_device_drift_correction() {
            let mut policy = VideoDriftTracker::new();
            let mut original = VideoDriftTracker::new();
            for (source, wall) in [(2.0, 2.0), (10.1, 10.0), (60.3, 60.0)] {
                let source = Duration::from_secs_f64(source);
                let wall = Duration::from_secs_f64(wall);
                let actual = calculate_video_timestamp(
                    &mut policy,
                    Timestamp::SystemTime(std::time::SystemTime::now()),
                    source,
                    source,
                    wall,
                    false,
                );
                assert_eq!(actual, original.calculate_timestamp(source, wall));
            }
        }

        #[test]
        fn source_bound_and_previous_floor_survive_future_clock_glitch() {
            let mut tracker = VideoDriftTracker::new();
            let wall = Duration::from_secs(1);
            let bound =
                wall.saturating_add(Duration::from_secs_f64(VIDEO_WALL_CLOCK_TOLERANCE_SECS));
            let capped = calculate(&mut tracker, 100_000_000_000, 1_000_000_000, false);
            assert_eq!(capped, bound);
            assert_eq!(calculate(&mut tracker, 0, 900_000_000, false), bound);
            assert!(tracker.capped_frame_count() > 0);
        }

        #[test]
        fn audio_sample_clock_does_not_follow_video_arrival_jitter() {
            let mut video = VideoDriftTracker::new();
            let mut audio = AudioTimestampGenerator::new(48_000);
            for frame in 0..180u64 {
                let source = Duration::from_nanos(frame * 1_000_000_000 / 30);
                let wall = source.saturating_add(Duration::from_millis(if frame % 3 == 0 {
                    180
                } else {
                    50
                }));
                let pts = calculate_video_timestamp(
                    &mut video,
                    frame_timestamp(),
                    source,
                    source,
                    wall,
                    false,
                );
                let audio_pts = audio.next_timestamp(1600);
                assert!(pts.abs_diff(audio_pts) <= Duration::from_nanos(1));
            }
        }

        #[test]
        fn drain_uses_same_content_timeline_not_drain_arrival() {
            let mut tracker = VideoDriftTracker::new();
            calculate(&mut tracker, 3_000_000_000, 3_050_000_000, false);
            assert_eq!(
                calculate(&mut tracker, 3_033_000_000, 4_000_000_000, false),
                ns(3_033_000_000)
            );
            assert_eq!(
                calculate(&mut tracker, 3_066_000_000, 4_001_000_000, false),
                ns(3_066_000_000)
            );
        }

        #[test]
        fn static_last_frame_tail_still_covers_stop_content_time() {
            let mut tracker = VideoDriftTracker::new();
            let last = calculate(&mut tracker, 3_000_000_000, 3_050_000_000, false);
            assert_eq!(
                static_video_tail_timestamp(last, ns(7_000_000_000), ns(33_333_333)),
                Some(ns(6_966_666_667))
            );
        }
    }

    mod video_drift_tracker {
        use super::*;

        fn dur(secs: f64) -> Duration {
            Duration::from_secs_f64(secs)
        }

        #[test]
        fn no_correction_during_warmup() {
            let mut tracker = VideoDriftTracker::new();
            let camera_duration = dur(1.5);
            let wall_clock = dur(1.5);
            let result = tracker.calculate_timestamp(camera_duration, wall_clock);
            assert_eq!(
                result, camera_duration,
                "During warmup: should return unmodified camera duration"
            );
            assert!(
                tracker.baseline_offset_secs().is_none(),
                "Baseline should not be set during warmup"
            );
        }

        #[test]
        fn captures_baseline_after_warmup() {
            let mut tracker = VideoDriftTracker::new();
            let buffer_delay = 0.05;
            let wall_clock = dur(2.0);
            let camera_duration = dur(2.0 + buffer_delay);

            tracker.calculate_timestamp(camera_duration, wall_clock);

            assert!(tracker.baseline_offset_secs().is_some());
            let baseline = tracker.baseline_offset_secs().unwrap();
            assert!(
                (baseline - buffer_delay).abs() < 0.001,
                "Baseline should be ~{buffer_delay:.3}s, got {baseline:.3}s"
            );
        }

        #[test]
        fn keeps_source_content_clock_after_anchor() {
            let mut tracker = VideoDriftTracker::new();
            let buffer_delay = 0.05;

            let wall_clock_1 = dur(2.0);
            let camera_1 = dur(2.0 + buffer_delay);
            tracker.calculate_timestamp(camera_1, wall_clock_1);

            let wall_clock_2 = dur(10.0);
            let camera_2 = dur(10.0 + buffer_delay);
            let result = tracker.calculate_timestamp(camera_2, wall_clock_2);

            // Output stays continuous with the source content clock (anchored at
            // the warmup boundary) instead of rebasing onto the wall clock, so the
            // constant startup offset is preserved rather than injected as a step.
            assert!(
                (result.as_secs_f64() - camera_2.as_secs_f64()).abs() < 0.01,
                "expected ~{:.3}s (source content time), got {:.3}s",
                camera_2.as_secs_f64(),
                result.as_secs_f64()
            );
        }

        #[test]
        fn corrects_drift_after_baseline() {
            let mut tracker = VideoDriftTracker::new();
            let buffer_delay = 0.05;
            let drift_factor = 1.005;

            let wall_clock_1 = dur(2.0);
            let camera_1 = dur(2.0 * drift_factor + buffer_delay);
            tracker.calculate_timestamp(camera_1, wall_clock_1);

            let wall_clock_2 = dur(60.0);
            let camera_2 = dur(60.0 * drift_factor + buffer_delay);
            let result = tracker.calculate_timestamp(camera_2, wall_clock_2);

            let expected = wall_clock_2;
            assert!(
                (result.as_secs_f64() - expected.as_secs_f64()).abs() < 0.5,
                "With drift and baseline correction: expected ~{:.3}s, got {:.3}s",
                expected.as_secs_f64(),
                result.as_secs_f64()
            );
        }

        #[test]
        fn bounds_runaway_source_to_wall_clock() {
            let mut tracker = VideoDriftTracker::new();

            tracker.calculate_timestamp(dur(2.0), dur(2.0));

            // Source content time races far ahead of real time; the output must
            // stay pinned to the wall clock, never follow the runaway source.
            let camera = dur(100.0);
            let wall_clock = dur(80.0);
            let result = tracker.calculate_timestamp(camera, wall_clock);
            let max_allowed = 80.0 + VIDEO_WALL_CLOCK_TOLERANCE_SECS;
            assert!(
                result.as_secs_f64() <= max_allowed + 0.001,
                "Expected output bounded to ~{:.3}s, got {:.3}s",
                max_allowed,
                result.as_secs_f64()
            );
            assert!(
                (result.as_secs_f64() - 80.0).abs() < 0.2,
                "Expected output to track wall clock 80.0s, got {:.3}s",
                result.as_secs_f64()
            );
        }

        #[test]
        fn clamps_output_to_wall_clock_bound() {
            let mut tracker = VideoDriftTracker::new();

            // Anchor with the source clock already ahead of the wall clock so a
            // later frame's anchored time would exceed the wall-clock bound.
            tracker.calculate_timestamp(dur(2.5), dur(2.0));

            let result = tracker.calculate_timestamp(dur(3.0), dur(2.2));
            let max_allowed = 2.2 + VIDEO_WALL_CLOCK_TOLERANCE_SECS;
            assert!(
                result.as_secs_f64() <= max_allowed + 0.001,
                "Expected clamp to ~{:.3}s, got {:.3}s",
                max_allowed,
                result.as_secs_f64()
            );
            assert!(
                tracker.capped_frame_count() > 0,
                "Should have capped at least one frame"
            );
        }

        /// Deterministic pseudo-random stream for jitter/fps sampling.
        struct ChainRng(u64);

        impl ChainRng {
            fn next_f64(&mut self) -> f64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (self.0 >> 11) as f64 / (1u64 << 53) as f64
            }
        }

        /// Runs a synthetic source delivering at `actual_fps` (with optional
        /// bounded timestamp jitter) through the full video timestamp chain —
        /// SourceClockState remap, anomaly tracking, drift correction — as
        /// configured for `nominal_fps`, and asserts the mux timestamps stay
        /// monotonic and track the wall clock. This is what keeps video in
        /// sync with the sample-counted audio leg regardless of what rate a
        /// device actually delivers.
        fn assert_chain_tracks_wall_clock(
            actual_fps: f64,
            nominal_fps: u32,
            jitter_frac: f64,
            seed: u64,
            span_secs: f64,
        ) {
            let timestamps = Timestamps::now();
            let master_clock = MasterClock::new(timestamps, 48_000);
            let mut source_clock = SourceClockState::new("video");
            let mut anomaly_tracker = TimestampAnomalyTracker::new("video");
            let mut drift_tracker = VideoDriftTracker::new();
            let mut rng = ChainRng(seed);

            let combo = format!(
                "actual={actual_fps}fps nominal={nominal_fps}fps jitter={jitter_frac} seed={seed}"
            );

            let nominal_frame_duration_ns = 1_000_000_000u64 / u64::from(nominal_fps.max(1));
            let real_delta_secs = 1.0 / actual_fps;

            let start = timestamps.instant();
            let frames = (span_secs * actual_fps) as u32;
            let mut last_duration = Duration::ZERO;
            let mut last_elapsed = Duration::ZERO;

            for i in 0..frames {
                let jitter_secs = (rng.next_f64() * 2.0 - 1.0) * jitter_frac * real_delta_secs;
                let elapsed =
                    Duration::from_secs_f64((i as f64 * real_delta_secs + jitter_secs).max(0.0));
                last_elapsed = elapsed;
                let frame_ts = Timestamp::Instant(start + elapsed);

                let remap = remap_video_timestamp(
                    &mut source_clock,
                    &master_clock,
                    frame_ts,
                    nominal_frame_duration_ns,
                );
                let remapped_ts = Timestamp::Instant(timestamps.instant() + remap.duration());

                let raw_duration = anomaly_tracker
                    .process_timestamp(remapped_ts, timestamps, elapsed)
                    .unwrap_or_else(|e| {
                        panic!("[{combo}] anomaly error at frame {i}: {e:?}");
                    });
                let duration = drift_tracker.calculate_timestamp(raw_duration, elapsed);

                assert!(
                    duration >= last_duration,
                    "[{combo}] frame {i}: mux timestamp went backwards \
                     ({last_duration:?} -> {duration:?})"
                );
                last_duration = duration;
            }

            let error = last_duration.as_secs_f64() - last_elapsed.as_secs_f64();
            assert!(
                error.abs() < 0.2,
                "[{combo}] final mux timestamp {last_duration:?} should track the wall clock \
                 {last_elapsed:?} (off by {error:.3}s; re-timing to the nominal rate would be \
                 off by {:.1}s)",
                last_elapsed.as_secs_f64() * (nominal_fps as f64 / actual_fps - 1.0)
            );
        }

        /// Regression: a camera free-running at 60fps while the pipeline is
        /// configured for 30fps (AVFoundation format default vs the selected
        /// frame-rate range) must still produce wall-clock durations. The
        /// smoothing ladder previously re-timed such sources to the nominal
        /// rate in a non-monotonic sawtooth, which the encoder then locked
        /// into nominal CFR — recordings came out exactly 2x too long with
        /// the video at 0.5x speed.
        #[test]
        fn fps_mismatch_chain_keeps_wall_clock_durations() {
            // ~6.8s at 60fps into a 30fps config: the shape of the original
            // report (410 frames).
            assert_chain_tracks_wall_clock(60.0, 30, 0.0, 1, 6.83);
        }

        /// Whatever a device actually delivers — slow trickles, standard
        /// rates, or a 1000fps camera — the video timeline must track the
        /// wall clock so it stays in sync with audio.
        #[test]
        fn chain_tracks_wall_clock_across_fps_matrix() {
            for nominal_fps in [24u32, 30, 60] {
                for actual_fps in [
                    10.0, 15.0, 24.0, 25.0, 29.97, 30.0, 48.0, 60.0, 90.0, 120.0, 240.0, 500.0,
                    1000.0,
                ] {
                    assert_chain_tracks_wall_clock(actual_fps, nominal_fps, 0.0, 2, 5.0);
                }
            }
        }

        /// Randomized (seeded, deterministic) delivery rates with timestamp
        /// jitter: real capture cadences are never exact.
        #[test]
        fn chain_tracks_wall_clock_with_random_fps_and_jitter() {
            let mut rng = ChainRng(0xCA9_5EED);
            for round in 0..20 {
                let actual_fps = 5.0 + rng.next_f64() * 995.0;
                let nominal_fps = [24u32, 30, 60][(rng.next_f64() * 3.0) as usize % 3];
                assert_chain_tracks_wall_clock(actual_fps, nominal_fps, 0.3, 1000 + round, 4.0);
            }
        }

        #[test]
        fn simulates_real_world_camera_scenario() {
            let mut tracker = VideoDriftTracker::new();
            let initial_offset = 0.03;
            let drift_rate = 0.003;

            let mut camera_time = initial_offset;
            let mut wall_time = 0.0;
            let step = 0.5;

            while wall_time < 60.0 {
                wall_time += step;
                camera_time += step * (1.0 + drift_rate);

                let result = tracker.calculate_timestamp(dur(camera_time), dur(wall_time));

                if wall_time >= 2.0 {
                    let error = (result.as_secs_f64() - wall_time).abs();
                    assert!(
                        error < 0.5,
                        "At wall_time={:.1}s: corrected {:.3}s should be close to wall clock",
                        wall_time,
                        result.as_secs_f64()
                    );
                }
            }

            let final_result = tracker.calculate_timestamp(dur(camera_time), dur(wall_time));
            assert!(
                (final_result.as_secs_f64() - wall_time).abs() < 1.0,
                "Final timestamp {:.3}s should be close to wall clock {:.3}s",
                final_result.as_secs_f64(),
                wall_time
            );
        }

        #[test]
        fn preserves_baseline_across_multiple_calls() {
            let mut tracker = VideoDriftTracker::new();

            tracker.calculate_timestamp(dur(2.1), dur(2.0));
            let first_baseline = tracker.baseline_offset_secs();

            tracker.calculate_timestamp(dur(10.1), dur(10.0));

            assert_eq!(
                first_baseline,
                tracker.baseline_offset_secs(),
                "Baseline should not change after initial capture"
            );
        }

        #[test]
        fn caps_to_wall_clock_during_warmup() {
            let mut tracker = VideoDriftTracker::new();
            let wall_clock = dur(1.0);
            let camera_duration = dur(1.5);
            let result = tracker.calculate_timestamp(camera_duration, wall_clock);
            let max_allowed = 1.0 + VIDEO_WALL_CLOCK_TOLERANCE_SECS;
            assert!(
                result.as_secs_f64() <= max_allowed + 0.001,
                "During warmup: expected ~{:.3}s (capped), got {:.3}s",
                max_allowed,
                result.as_secs_f64()
            );
            assert_eq!(
                tracker.capped_frame_count(),
                1,
                "Should have capped one frame"
            );
        }

        #[test]
        fn tracks_wall_clock_when_source_runs_ahead_after_warmup() {
            let mut tracker = VideoDriftTracker::new();
            tracker.calculate_timestamp(dur(2.0), dur(2.0));

            // Source content time is ahead of the wall clock; anchored output
            // tracks the wall clock rather than the runaway source.
            let wall_clock = dur(5.0);
            let camera_duration = dur(5.5);
            let result = tracker.calculate_timestamp(camera_duration, wall_clock);
            assert!(
                (result.as_secs_f64() - 5.0).abs() < 0.001,
                "After warmup: expected output to track wall clock 5.0s, got {:.3}s",
                result.as_secs_f64()
            );
        }
    }

    // End-to-end A/V sync gate: the software equivalent of a beep+flash
    // clapperboard. It drives the real video timestamp logic (`VideoDriftTracker`)
    // and the real audio timestamp logic (`AudioTimestampGenerator`) over one
    // shared capture timeline and asserts that a flash and its co-timed beep
    // resolve to the same output PTS — the property that guarantees lip-sync.
    //
    // It reproduces the two historically dangerous conditions:
    //   1. a capture startup latency, where the source content clock lags the
    //      pipeline wall clock (this is what previously injected a ~0.6s step at
    //      the 2s warmup boundary and pushed video behind audio), and
    //   2. a mid-recording static-screen gap that the anomaly tracker collapses.
    // A regression in either leg surfaces here as a non-zero offset, exactly as
    // it would on a real beep/flash recording analysed by `av-sync-check`.
    mod av_sync_gate {
        use super::*;

        const FPS: u32 = 30;
        const SAMPLE_RATE: u32 = 48_000;
        // Lip-sync is imperceptible far below this; the bug we guard against was
        // ~600ms, so a 5ms gate keeps enormous margin while staying strict.
        const TOLERANCE_SECS: f64 = 0.005;

        fn frame_dt() -> f64 {
            1.0 / FPS as f64
        }

        // Output PTS the audio leg assigns to a beep captured `content_secs` after
        // the first audio sample, driven through the real generator.
        fn audio_beep_pts_secs(content_secs: f64) -> f64 {
            let mut generator = AudioTimestampGenerator::new(SAMPLE_RATE);
            let samples = (content_secs * SAMPLE_RATE as f64).round() as u64;
            if samples > 0 {
                generator.next_timestamp(samples);
            }
            generator.next_timestamp(0).as_secs_f64()
        }

        // Drives the real video timestamp logic over a capture timeline that
        // begins `startup_secs` after the pipeline clock, optionally with a
        // static-screen gap of `gap_len_secs` starting at real time `gap_at_secs`.
        // Returns (real_capture_secs, output_pts_secs) for every emitted frame.
        fn simulate_video(
            startup_secs: f64,
            gap: Option<(f64, f64)>,
            total_real_secs: f64,
        ) -> Vec<(f64, f64)> {
            let dt = frame_dt();
            let mut drift = VideoDriftTracker::new();
            let (gap_at_secs, gap_len_secs) = gap.unwrap_or((f64::INFINITY, 0.0));
            let mut frames = Vec::new();

            let mut k = 0u64;
            loop {
                let real = startup_secs + k as f64 * dt;
                if real > total_real_secs + 1e-9 {
                    break;
                }
                k += 1;

                // No frames are delivered while the screen is static.
                if real > gap_at_secs && real <= gap_at_secs + gap_len_secs {
                    continue;
                }

                // The wall clock advances in real time (including across the gap).
                let wall = real;
                // The anomaly tracker collapses a static-screen gap, so the raw
                // source content time skips it.
                let gap_removed = if real > gap_at_secs + gap_len_secs {
                    gap_len_secs
                } else {
                    0.0
                };
                let raw = (real - startup_secs - gap_removed).max(0.0);

                let pts = drift
                    .calculate_timestamp(
                        Duration::from_secs_f64(raw),
                        Duration::from_secs_f64(wall),
                    )
                    .as_secs_f64();
                frames.push((real, pts));
            }

            frames
        }

        fn video_pts_at_real(frames: &[(f64, f64)], real: f64) -> f64 {
            frames
                .iter()
                .min_by(|a, b| {
                    (a.0 - real)
                        .abs()
                        .partial_cmp(&(b.0 - real).abs())
                        .expect("finite frame times")
                })
                .map(|(_, pts)| *pts)
                .expect("at least one frame emitted")
        }

        // For a flash captured at real time `real`, its co-timed beep is at audio
        // content time `real - startup` (audio is zeroed at the first sample, which
        // arrives at the same instant as the first video frame). Asserts the video
        // output PTS matches the beep PTS within tolerance.
        fn assert_flash_beep_aligned(
            frames: &[(f64, f64)],
            startup_secs: f64,
            real_markers: &[f64],
        ) -> f64 {
            let mut max_off = 0.0_f64;
            for &real in real_markers {
                let video = video_pts_at_real(frames, real);
                let beep = audio_beep_pts_secs(real - startup_secs);
                let off = (video - beep).abs();
                max_off = max_off.max(off);
                assert!(
                    off < TOLERANCE_SECS,
                    "A/V offset {off:.5}s at real {real:.3}s (video_pts={video:.5} beep_pts={beep:.5})"
                );
            }
            max_off
        }

        #[test]
        fn flash_and_beep_align_with_startup_latency() {
            let startup = 0.5;
            let frames = simulate_video(startup, None, 6.0);

            // Markers on exact frame boundaries (1s..5s of content) so the
            // measurement is pure A/V offset, free of frame quantisation. These
            // straddle the 2s warmup boundary where the old bug appeared.
            let markers: Vec<f64> = (1..=5).map(|n| startup + n as f64).collect();
            let max_off = assert_flash_beep_aligned(&frames, startup, &markers);
            assert!(max_off < TOLERANCE_SECS, "max A/V offset {max_off:.5}s");
        }

        #[test]
        fn flash_and_beep_align_across_static_screen_gap() {
            let startup = 0.5;
            let gap_at = startup + 4.0;
            let gap_len = 2.0;
            let frames = simulate_video(startup, Some((gap_at, gap_len)), 10.0);

            // Markers before the gap and after it resumes, all on frame boundaries.
            let markers = [
                startup + 1.0,
                startup + 3.0,
                gap_at + gap_len + 1.0,
                gap_at + gap_len + 2.0,
            ];
            assert_flash_beep_aligned(&frames, startup, &markers);
        }

        #[test]
        fn flash_and_beep_stay_aligned_over_long_recording() {
            let startup = 0.5;
            let frames = simulate_video(startup, None, 61.0);

            let markers: Vec<f64> = (1..=60).map(|n| startup + n as f64).collect();
            let max_off = assert_flash_beep_aligned(&frames, startup, &markers);
            assert!(
                max_off < TOLERANCE_SECS,
                "A/V offset must not accumulate over a minute, got {max_off:.5}s"
            );
        }

        // Proves the gate is actually sensitive: a timeline that emits the old
        // wall-clock-rebased PTS (video pts == wall clock, ignoring that audio is
        // zeroed at the first sample) must be flagged as desynced.
        #[test]
        fn gate_detects_wall_clock_rebase_desync() {
            let startup = 0.5;
            let buggy_frames: Vec<(f64, f64)> = (0..200)
                .map(|k| {
                    let real = startup + k as f64 * frame_dt();
                    (real, real)
                })
                .collect();

            let video = video_pts_at_real(&buggy_frames, startup + 3.0);
            let beep = audio_beep_pts_secs(3.0);
            assert!(
                (video - beep).abs() > 0.1,
                "gate must flag the wall-clock-rebase desync (video={video:.4} beep={beep:.4})"
            );
        }
    }

    mod timestamp_anomaly_tracker {
        use super::*;

        fn make_timestamps() -> Timestamps {
            Timestamps::now()
        }

        fn make_timestamp(timestamps: Timestamps, offset: Duration) -> Timestamp {
            Timestamp::Instant(timestamps.instant() + offset)
        }

        #[test]
        fn normal_frames_produce_no_anomalies() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..10u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            assert_eq!(tracker.anomaly_count, 0);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 0);
            assert!(tracker.wall_clock_start.is_some());
            assert!(tracker.last_valid_wall_clock.is_some());
        }

        #[test]
        fn wall_clock_confirmed_forward_jump_not_counted_as_anomaly() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..5u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            assert_eq!(tracker.anomaly_count, 0);

            tracker.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(3));

            let jump_ts = make_timestamp(timestamps, Duration::from_millis(4 * 33 + 3000));
            tracker
                .process_timestamp(jump_ts, timestamps, Duration::from_millis(4 * 33))
                .unwrap();

            assert_eq!(tracker.anomaly_count, 0);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 1);
            assert_eq!(tracker.consecutive_anomalies, 0);
        }

        #[test]
        fn spurious_forward_jump_counted_as_anomaly() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..5u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            assert_eq!(tracker.anomaly_count, 0);

            let jump_ts = make_timestamp(timestamps, Duration::from_millis(4 * 33 + 3000));
            tracker
                .process_timestamp(jump_ts, timestamps, Duration::from_millis(4 * 33))
                .unwrap();

            assert_eq!(tracker.anomaly_count, 1);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 0);
            assert_eq!(tracker.consecutive_anomalies, 0);
        }

        #[test]
        fn resync_flag_set_on_both_confirmed_and_spurious_jumps() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..5u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            tracker.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(3));

            let jump_ts = make_timestamp(timestamps, Duration::from_millis(4 * 33 + 3000));
            let accepted = tracker
                .process_timestamp(jump_ts, timestamps, Duration::from_millis(4 * 33))
                .unwrap();

            // A wall-clock-confirmed jump is a real gap in frame delivery and
            // passes through unmodified — it is not a resync.
            assert!(
                !tracker.take_resync_flag(),
                "Confirmed gap must not be treated as a timeline resync"
            );
            assert!(
                (accepted.as_secs_f64() - (4.0 * 0.033 + 3.0)).abs() < 0.05,
                "confirmed gap must pass through, got {accepted:?}"
            );

            let next_ts =
                make_timestamp(timestamps, Duration::from_millis(4 * 33 + 3000 + 33 + 3000));
            tracker
                .process_timestamp(
                    next_ts,
                    timestamps,
                    Duration::from_millis(4 * 33 + 3000 + 33),
                )
                .unwrap();

            assert!(
                tracker.take_resync_flag(),
                "Resync flag should be set after spurious jump"
            );
            assert_eq!(tracker.anomaly_count, 1);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 1);
        }

        #[test]
        fn multiple_confirmed_jumps_tracked_separately() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..3u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            tracker.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(3));

            let jump1 = make_timestamp(timestamps, Duration::from_millis(2 * 33 + 3000));
            tracker
                .process_timestamp(jump1, timestamps, Duration::from_millis(2 * 33))
                .unwrap();
            tracker.take_resync_flag();

            let normal = make_timestamp(timestamps, Duration::from_millis(2 * 33 + 3000 + 33));
            tracker
                .process_timestamp(
                    normal,
                    timestamps,
                    Duration::from_millis(2 * 33 + 3000 + 33),
                )
                .unwrap();

            tracker.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(5));

            let jump2 =
                make_timestamp(timestamps, Duration::from_millis(2 * 33 + 3000 + 66 + 5000));
            tracker
                .process_timestamp(jump2, timestamps, Duration::from_millis(2 * 33 + 3000 + 66))
                .unwrap();

            assert_eq!(tracker.anomaly_count, 0);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 2);
            assert_eq!(
                tracker.resync_count, 0,
                "confirmed gaps pass through; they are not timeline resyncs"
            );
        }

        // A loaded encoder can drain the pre-gap backlog and the post-gap
        // frame back-to-back, so the arrival-spacing heuristic sees no wall
        // gap even though the capture timestamps carry a real >2s delivery
        // gap. The timestamps staying at-or-behind the wall clock is what
        // proves the gap real; collapsing it here permanently desynced any
        // recording whose gap began before the drift anchor existed.
        #[test]
        fn bunched_real_gap_behind_wall_clock_is_accepted() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            // Frames 0..0.5s processed in a burst (arrival gaps ~0).
            for i in 0..15u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            // The post-gap frame arrives immediately after (bunched), but its
            // timestamp (4.9s) is behind the wall clock (5.0s): a real gap.
            let jump_ts = make_timestamp(timestamps, Duration::from_millis(4900));
            let accepted = tracker
                .process_timestamp(jump_ts, timestamps, Duration::from_millis(5000))
                .unwrap();

            assert!(
                (accepted.as_secs_f64() - 4.9).abs() < 0.05,
                "real gap must pass through, got {accepted:?}"
            );
            assert_eq!(tracker.anomaly_count, 0);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 1);
        }

        // The inverse case: a timestamp landing ahead of the wall clock can
        // only be a source-clock glitch — no real frame is stamped in the
        // future — so it must still be collapsed, bunched arrival or not.
        #[test]
        fn future_stamped_jump_is_still_collapsed() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..15u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            let jump_ts = make_timestamp(timestamps, Duration::from_millis(4900));
            let collapsed = tracker
                .process_timestamp(jump_ts, timestamps, Duration::from_millis(15 * 33))
                .unwrap();

            assert!(
                collapsed.as_secs_f64() < 1.0,
                "future-stamped glitch must be collapsed, got {collapsed:?}"
            );
            assert_eq!(tracker.anomaly_count, 1);
            assert_eq!(tracker.wall_clock_confirmed_jumps, 0);
        }

        #[test]
        fn wall_clock_start_set_on_first_frame() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            assert!(tracker.wall_clock_start.is_none());

            let ts = make_timestamp(timestamps, Duration::ZERO);
            tracker
                .process_timestamp(ts, timestamps, Duration::ZERO)
                .unwrap();

            assert!(tracker.wall_clock_start.is_some());
        }

        #[test]
        fn confirmed_jump_still_tracks_forward_skew() {
            let mut tracker = TimestampAnomalyTracker::new("test");
            let timestamps = make_timestamps();

            for i in 0..3u64 {
                let ts = make_timestamp(timestamps, Duration::from_millis(i * 33));
                tracker
                    .process_timestamp(ts, timestamps, Duration::from_millis(i * 33))
                    .unwrap();
            }

            tracker.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(3));

            let jump_ts = make_timestamp(timestamps, Duration::from_millis(2 * 33 + 3000));
            tracker
                .process_timestamp(jump_ts, timestamps, Duration::from_millis(2 * 33))
                .unwrap();

            assert_eq!(tracker.wall_clock_confirmed_jumps, 1);
            assert_eq!(tracker.anomaly_count, 0);
            assert!(tracker.total_forward_skew_secs > 2.0);
        }

        // Mirrors the mux-video task: a trusted/direct frame's remapped timestamp tracks real
        // source time, the anomaly tracker collapses large source-clock jumps, and the drift
        // tracker advances by the wall-clock delta from its boundary anchor. The two stages must
        // compose so that the muxed video PTS tracks the wall clock the audio leg is also
        // reconciled against, while keeping the boundary anchor stable.
        fn run_video_frame(
            anomaly: &mut TimestampAnomalyTracker,
            drift: &mut VideoDriftTracker,
            timestamps: Timestamps,
            source_secs: f64,
            wall_secs: f64,
        ) -> f64 {
            let remapped =
                Timestamp::Instant(timestamps.instant() + Duration::from_secs_f64(source_secs));
            let raw = anomaly
                .process_timestamp(remapped, timestamps, Duration::from_secs_f64(wall_secs))
                .unwrap();
            let _ = anomaly.take_resync_flag();
            drift
                .calculate_timestamp(raw, Duration::from_secs_f64(wall_secs))
                .as_secs_f64()
        }

        // WGC / ScreenCaptureKit deliver no frames while the screen is static, so an idle
        // period longer than LARGE_FORWARD_JUMP_SECS arrives as a single forward jump once the
        // screen changes again. The anomaly tracker collapses that jump; the drift tracker
        // advances by the wall-clock delta from its anchor, which already includes the gap.
        // Because audio keeps recording through the gap, the resumed video frame MUST land at
        // wall-clock time, not behind it — otherwise the held frame would under-cover the static
        // period and every subsequent action would appear ahead of its audio. Regression guard
        // against the wall-clock-delta anchoring being broken.
        #[test]
        fn static_screen_gap_keeps_video_pinned_to_wall_clock() {
            let mut anomaly = TimestampAnomalyTracker::new("video");
            let mut drift = VideoDriftTracker::new();
            let timestamps = make_timestamps();
            let frame = 1.0 / 30.0;

            let mut t = 0.0;
            while t < 3.0 {
                let out = run_video_frame(&mut anomaly, &mut drift, timestamps, t, t);
                assert!(
                    (out - t).abs() < 0.15,
                    "active frame at {t:.3}s drifted to {out:.3}s"
                );
                t += frame;
            }

            anomaly.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(5));
            t += 5.0;
            let resume = run_video_frame(&mut anomaly, &mut drift, timestamps, t, t);
            assert!(
                (resume - t).abs() < 0.15,
                "resume frame after a 5s static gap landed at {resume:.3}s but wall clock is \
                 {t:.3}s — a {:.3}s video-behind-audio desync",
                (resume - t).abs()
            );

            for _ in 0..90 {
                t += frame;
                let out = run_video_frame(&mut anomaly, &mut drift, timestamps, t, t);
                assert!(
                    (out - t).abs() < 0.15,
                    "post-gap frame at {t:.3}s drifted to {out:.3}s (residual catch-up ramp)"
                );
            }
        }

        // A slideshow / tutorial with repeated static slides must not accumulate
        // video-vs-wall-clock skew cycle over cycle.
        #[test]
        fn repeated_static_gaps_do_not_accumulate_desync() {
            let mut anomaly = TimestampAnomalyTracker::new("video");
            let mut drift = VideoDriftTracker::new();
            let timestamps = make_timestamps();
            let frame = 1.0 / 30.0;
            let mut t = 0.0;
            let mut max_skew = 0.0f64;

            for _ in 0..90 {
                let out = run_video_frame(&mut anomaly, &mut drift, timestamps, t, t);
                max_skew = max_skew.max((out - t).abs());
                t += frame;
            }

            for _ in 0..5 {
                anomaly.last_valid_wall_clock = Instant::now().checked_sub(Duration::from_secs(5));
                t += 5.0;
                let out = run_video_frame(&mut anomaly, &mut drift, timestamps, t, t);
                max_skew = max_skew.max((out - t).abs());
                for _ in 0..60 {
                    t += frame;
                    let out = run_video_frame(&mut anomaly, &mut drift, timestamps, t, t);
                    max_skew = max_skew.max((out - t).abs());
                }
            }

            assert!(
                max_skew < 0.2,
                "repeated static gaps accumulated {max_skew:.3}s of video-vs-wall-clock skew"
            );
        }
    }

    #[cfg(target_os = "macos")]
    mod instant_video_finish {
        use super::*;

        #[tokio::test]
        async fn still_capturing_or_normally_scheduled_keeps_the_original_limit() {
            for overrun in [
                Duration::ZERO,
                Duration::from_millis(499),
                Duration::from_secs(2),
            ] {
                let finish = InstantVideoFinish::new(
                    Instant::now(),
                    Instant::now() + Duration::from_secs(10),
                );
                finish.drain_timeout(overrun);
                if overrun < Duration::from_millis(500) {
                    assert!(finish.writer_claimed(false).is_none());
                }
                let done = future::pending().boxed().shared();
                let error = tokio::time::timeout(
                    Duration::from_secs(1),
                    finish.wait_for_completion(done, Duration::ZERO),
                )
                .await
                .unwrap()
                .unwrap_err();
                assert!(error.to_string().contains("tasks may still be running"));
                assert!(finish.writer_claimed(true).is_none());
                assert!(!finish.is_waiting());
            }
        }

        #[tokio::test]
        async fn late_finish_observes_the_same_result_including_errors() {
            for delayed_writer in [false, true] {
                for failure in [false, true] {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    let finish = InstantVideoFinish::new(Instant::now(), deadline);
                    if !delayed_writer {
                        finish.drain_timeout(Duration::from_millis(2507));
                    }
                    assert_eq!(finish.writer_claimed(delayed_writer), Some(deadline));
                    let (release, blocked) = oneshot::channel();
                    let done = async move {
                        blocked.await.unwrap();
                        if failure {
                            Err(PipelineDoneError(Arc::new(anyhow!("late write failed"))))
                        } else {
                            Ok(())
                        }
                    }
                    .boxed()
                    .shared();
                    let wait = finish.wait_for_completion(done.clone(), Duration::ZERO);
                    tokio::pin!(wait);
                    assert!(
                        tokio::time::timeout(Duration::from_millis(20), &mut wait)
                            .await
                            .is_err()
                    );
                    release.send(()).unwrap();
                    wait.await.unwrap();
                    if failure {
                        assert_eq!(done.await.unwrap_err().to_string(), "late write failed");
                    } else {
                        done.await.unwrap();
                    }
                }
            }
        }

        #[tokio::test]
        async fn losing_the_owner_closes_both_pending_and_future_claims() {
            for claimed in [false, true] {
                let finish = InstantVideoFinish::new(
                    Instant::now(),
                    Instant::now() + Duration::from_secs(30),
                );
                let done = future::pending().boxed().shared();
                let mut wait = Box::pin(finish.wait_for_completion(done, PIPELINE_STOP_TIMEOUT));
                assert!(futures::poll!(&mut wait).is_pending());
                if claimed {
                    assert!(finish.writer_claimed(true).is_some());
                    assert!(finish.is_waiting());
                }
                drop(wait);
                assert!(!finish.is_waiting());
                assert!(finish.writer_claimed(true).is_none());
            }
        }

        #[tokio::test]
        async fn an_unresponsive_late_writer_cannot_renew_its_deadline() {
            let deadline = Instant::now() + Duration::from_millis(40);
            let finish = InstantVideoFinish::new(Instant::now(), deadline);
            assert_eq!(finish.writer_claimed(true), Some(deadline));
            let done = future::pending().boxed().shared();
            let error = tokio::time::timeout(
                Duration::from_secs(1),
                finish.wait_for_completion(done, Duration::ZERO),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(error.to_string().contains("writer may still be running"));
            assert!(Instant::now() >= deadline);
            assert!(finish.writer_claimed(true).is_none());
        }
    }

    mod finish_build {
        use super::*;

        enum FinishOutcome {
            Success,
            InnerError,
            OuterError,
            Panic,
        }

        struct FinishProbe {
            calls: Arc<std::sync::Mutex<Vec<Duration>>>,
            outcome: FinishOutcome,
            blocking: Option<(
                tokio::sync::oneshot::Sender<()>,
                std::sync::mpsc::Receiver<()>,
            )>,
        }

        impl FinishProbe {
            fn new(outcome: FinishOutcome) -> Self {
                Self {
                    calls: Arc::new(std::sync::Mutex::new(Vec::new())),
                    outcome,
                    blocking: None,
                }
            }
        }

        impl Muxer for FinishProbe {
            type Config = Self;

            fn setup(
                config: Self::Config,
                _output_path: PathBuf,
                _video_config: Option<VideoInfo>,
                _audio_config: Option<AudioInfo>,
                _pause_flag: Arc<AtomicBool>,
                _tasks: &mut TaskPool,
            ) -> impl Future<Output = anyhow::Result<Self>> + Send {
                std::future::ready(Ok(config))
            }

            fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
                self.calls.lock().unwrap().push(timestamp);
                if let Some((entered, release)) = self.blocking.take() {
                    entered
                        .send(())
                        .map_err(|_| anyhow!("finish observer dropped"))?;
                    release
                        .recv_timeout(Duration::from_secs(3))
                        .context("finish release timed out")?;
                }
                match self.outcome {
                    FinishOutcome::Success => Ok(Ok(())),
                    FinishOutcome::InnerError => Ok(Err(anyhow!("inner finish failure"))),
                    FinishOutcome::OuterError => Err(anyhow!("outer finish failure")),
                    FinishOutcome::Panic => panic!("finish panic"),
                }
            }
        }

        async fn finish_probe(outcome: FinishOutcome) -> anyhow::Result<anyhow::Result<()>> {
            let muxer = Arc::new(Mutex::new(FinishProbe::new(outcome)));
            finish_muxer(muxer.lock_owned().await, Duration::from_secs(7)).await
        }

        #[tokio::test(flavor = "current_thread")]
        async fn blocking_finish_keeps_runtime_responsive() {
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let mut probe = FinishProbe::new(FinishOutcome::Success);
            probe.blocking = Some((entered_tx, release_rx));
            let muxer = Arc::new(Mutex::new(probe));
            let guard = muxer.lock_owned().await;
            let finishing = tokio::spawn(finish_muxer(guard, Duration::from_secs(7)));

            tokio::time::timeout(Duration::from_secs(1), entered_rx)
                .await
                .unwrap()
                .unwrap();
            tokio::time::timeout(Duration::from_millis(100), async {
                tokio::time::sleep(Duration::from_millis(1)).await;
                assert!(!finishing.is_finished());
                release_tx.send(()).unwrap();
            })
            .await
            .unwrap();
            finishing.await.unwrap().unwrap().unwrap();
        }

        #[tokio::test]
        async fn blocking_finish_runs_once_with_the_captured_timestamp() {
            let probe = FinishProbe::new(FinishOutcome::Success);
            let calls = probe.calls.clone();
            let muxer = Arc::new(Mutex::new(probe));
            let timestamp = Duration::from_nanos(7_123_456_789);
            finish_muxer(muxer.lock_owned().await, timestamp)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*calls.lock().unwrap(), vec![timestamp]);
        }

        #[tokio::test]
        async fn blocking_finish_success_completes_pipeline() {
            resolve_pipeline_completion(
                Ok(()),
                finish_probe(FinishOutcome::Success).await,
                &PipelineStopSignal::default(),
            )
            .unwrap();
        }

        #[tokio::test]
        async fn blocking_finish_preserves_inner_failure() {
            let result = finish_probe(FinishOutcome::InnerError).await;
            assert!(result.is_ok());
            let error = resolve_pipeline_completion(Ok(()), result, &PipelineStopSignal::default())
                .unwrap_err();
            assert!(error.to_string().contains("inner finish failure"));
        }

        #[tokio::test]
        async fn blocking_finish_preserves_outer_failure() {
            let result = finish_probe(FinishOutcome::OuterError).await;
            assert!(result.is_err());
            let error = resolve_pipeline_completion(Ok(()), result, &PipelineStopSignal::default())
                .unwrap_err();
            assert!(error.to_string().contains("outer finish failure"));
        }

        #[tokio::test]
        async fn blocking_finish_panic_is_a_pipeline_failure() {
            let result = finish_probe(FinishOutcome::Panic).await;
            assert!(result.is_err());
            let error = resolve_pipeline_completion(Ok(()), result, &PipelineStopSignal::default())
                .unwrap_err();
            assert!(error.to_string().contains("Muxer finalization task failed"));
            assert!(
                error
                    .chain()
                    .any(|cause| cause.is::<tokio::task::JoinError>())
            );
        }

        #[test]
        fn treats_inner_muxer_finish_error_as_failure() {
            let result = resolve_pipeline_completion(
                Ok(()),
                Ok(Err(anyhow!("fragmented audio trailer write failed"))),
                &PipelineStopSignal::default(),
            );

            let error = result.expect_err("inner muxer failure should fail the pipeline");
            assert!(
                error
                    .to_string()
                    .contains("fragmented audio trailer write failed"),
                "error should include the muxer failure reason"
            );
        }

        #[test]
        fn preserves_task_failure_over_muxer_finish_success() {
            let result = resolve_pipeline_completion(
                Err(anyhow!("capture-video failed")),
                Ok(Ok(())),
                &PipelineStopSignal::default(),
            );

            let error = result.expect_err("task failure should fail the pipeline");
            assert!(
                error.to_string().contains("capture-video failed"),
                "error should include the task failure reason"
            );
        }

        #[test]
        fn succeeds_only_when_tasks_and_muxer_finish_succeed() {
            resolve_pipeline_completion(Ok(()), Ok(Ok(())), &PipelineStopSignal::default())
                .expect("pipeline should succeed when all work succeeds");
        }

        #[test]
        fn treats_user_stop_after_clean_finish_as_success() {
            let signal = PipelineStopSignal::default();
            signal.mark_user_stopped();

            resolve_pipeline_completion(Ok(()), Ok(Ok(())), &signal)
                .expect("user stop should complete cleanly after successful finish");
        }
    }

    mod pipeline_mux_send_failures {
        use super::*;

        #[derive(Clone, Copy)]
        struct TestVideoFrame {
            timestamp: Timestamp,
        }

        impl VideoFrame for TestVideoFrame {
            fn timestamp(&self) -> Timestamp {
                self.timestamp
            }
        }

        #[derive(Clone, Copy)]
        struct FailingVideoMuxerConfig {
            fail_after_frame: u64,
            fail_audio_after_frame: u64,
        }

        struct FailingVideoMuxer {
            fail_after_frame: u64,
            fail_audio_after_frame: u64,
            sent_video_frames: u64,
            sent_audio_frames: u64,
        }

        impl Muxer for FailingVideoMuxer {
            type Config = FailingVideoMuxerConfig;

            async fn setup(
                config: Self::Config,
                _output_path: PathBuf,
                _video_config: Option<VideoInfo>,
                _audio_config: Option<AudioInfo>,
                _pause_flag: Arc<AtomicBool>,
                _tasks: &mut TaskPool,
            ) -> anyhow::Result<Self>
            where
                Self: Sized,
            {
                Ok(Self {
                    fail_after_frame: config.fail_after_frame,
                    fail_audio_after_frame: config.fail_audio_after_frame,
                    sent_video_frames: 0,
                    sent_audio_frames: 0,
                })
            }

            fn finish(&mut self, _timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
                Ok(Ok(()))
            }
        }

        impl AudioMuxer for FailingVideoMuxer {
            fn send_audio_frame(
                &mut self,
                _frame: AudioFrame,
                _timestamp: Duration,
            ) -> anyhow::Result<()> {
                self.sent_audio_frames += 1;
                if self.sent_audio_frames >= self.fail_audio_after_frame {
                    return Err(anyhow!("audio mux send failed"));
                }
                Ok(())
            }
        }

        impl VideoMuxer for FailingVideoMuxer {
            type VideoFrame = TestVideoFrame;

            fn send_video_frame(
                &mut self,
                _frame: Self::VideoFrame,
                _timestamp: Duration,
            ) -> anyhow::Result<()> {
                self.sent_video_frames += 1;
                if self.sent_video_frames >= self.fail_after_frame {
                    return Err(anyhow!("video mux send failed"));
                }
                Ok(())
            }
        }

        #[derive(Clone, Copy)]
        struct FailingAudioMuxerConfig {
            fail_after_frame: u64,
        }

        struct FailingAudioMuxer {
            fail_after_frame: u64,
            sent_frames: u64,
        }

        impl Muxer for FailingAudioMuxer {
            type Config = FailingAudioMuxerConfig;

            async fn setup(
                config: Self::Config,
                _output_path: PathBuf,
                _video_config: Option<VideoInfo>,
                _audio_config: Option<AudioInfo>,
                _pause_flag: Arc<AtomicBool>,
                _tasks: &mut TaskPool,
            ) -> anyhow::Result<Self>
            where
                Self: Sized,
            {
                Ok(Self {
                    fail_after_frame: config.fail_after_frame,
                    sent_frames: 0,
                })
            }

            fn finish(&mut self, _timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
                Ok(Ok(()))
            }
        }

        impl AudioMuxer for FailingAudioMuxer {
            fn send_audio_frame(
                &mut self,
                _frame: AudioFrame,
                _timestamp: Duration,
            ) -> anyhow::Result<()> {
                self.sent_frames += 1;
                if self.sent_frames >= self.fail_after_frame {
                    return Err(anyhow!("audio mux send failed"));
                }
                Ok(())
            }
        }

        fn test_video_info() -> VideoInfo {
            VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30)
        }

        fn test_audio_info() -> AudioInfo {
            AudioInfo::new_raw(
                cap_media_info::Sample::F32(cap_media_info::Type::Packed),
                48_000,
                2,
            )
        }

        struct StopFrameVideoSource {
            span: Option<tokio::sync::oneshot::Receiver<Arc<VideoTimestampSpan>>>,
            sender: Option<mpsc::Sender<TestVideoFrame>>,
            timestamps: Timestamps,
        }

        impl VideoSource for StopFrameVideoSource {
            type Config = (
                Timestamps,
                tokio::sync::oneshot::Receiver<Arc<VideoTimestampSpan>>,
            );
            type Frame = TestVideoFrame;

            async fn setup(
                (timestamps, span): Self::Config,
                sender: mpsc::Sender<Self::Frame>,
                _: &mut SetupCtx,
            ) -> anyhow::Result<Self> {
                Ok(Self {
                    span: Some(span),
                    sender: Some(sender),
                    timestamps,
                })
            }

            fn video_info(&self) -> VideoInfo {
                test_video_info()
            }

            fn start(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
                async {
                    self.sender
                        .as_mut()
                        .unwrap()
                        .send(TestVideoFrame {
                            timestamp: Timestamp::Instant(self.timestamps.instant()),
                        })
                        .await?;
                    Ok(())
                }
                .boxed()
            }

            fn stop(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
                async {
                    if let Some(mut sender) = self.sender.take() {
                        let span = self.span.take().unwrap().await?;
                        span.drain_started.notified().await;
                        sender
                            .send(TestVideoFrame {
                                timestamp: Timestamp::Instant(
                                    self.timestamps.instant() + Duration::from_millis(33),
                                ),
                            })
                            .await?;
                    }
                    Ok(())
                }
                .boxed()
            }
        }

        #[tokio::test]
        async fn pipeline_stop_surfaces_video_mux_failure_during_drain() {
            for fail_after_frame in [2, u64::MAX] {
                let temp_dir = tempfile::tempdir().unwrap();
                let timestamps = Timestamps::now();
                let (tx, rx) = tokio::sync::oneshot::channel();
                let pipeline = OutputPipeline::builder(temp_dir.path().join("video.mp4"))
                    .with_video::<StopFrameVideoSource>((timestamps, rx))
                    .with_timestamps(timestamps)
                    .build::<FailingVideoMuxer>(FailingVideoMuxerConfig {
                        fail_after_frame,
                        fail_audio_after_frame: u64::MAX,
                    })
                    .await
                    .unwrap();
                let mut first = pipeline.first_timestamp_watch();
                tokio::time::timeout(Duration::from_secs(5), async {
                    while first.borrow_and_update().is_none() {
                        first.changed().await.unwrap();
                    }
                })
                .await
                .unwrap();
                let done = pipeline.done_fut();
                let span = pipeline.video_timestamp_span.clone();
                tx.send(span.clone()).unwrap();

                let stopped = tokio::time::timeout(Duration::from_secs(5), pipeline.stop())
                    .await
                    .unwrap();
                if fail_after_frame == 2 {
                    let error = stopped
                        .err()
                        .expect("Stop must report the rejected tail frame");
                    assert!(
                        error.to_string().contains(
                            "Video muxer stopped accepting frames at frame 2: video mux send failed"
                        ),
                        "{error:#}"
                    );
                    assert!(
                        done.await
                            .unwrap_err()
                            .to_string()
                            .contains("Video muxer stopped accepting frames at frame 2")
                    );
                    assert_eq!(span.get(), Some((Duration::ZERO, Duration::ZERO)));
                } else {
                    assert_eq!(stopped.unwrap().video_frame_count, 2);
                    done.await.unwrap();
                    assert!(span.get().unwrap().1 > Duration::ZERO);
                }
            }
        }

        #[tokio::test]
        async fn pipeline_done_future_surfaces_video_mux_send_failure() {
            let temp_dir = tempfile::tempdir().expect("temp dir should be created");
            let timestamps = Timestamps::now();
            let (video_tx, video_rx) = flume::bounded(4);
            let pipeline = OutputPipeline::builder(temp_dir.path().join("video.mp4"))
                .with_video::<ChannelVideoSource<TestVideoFrame>>(ChannelVideoSourceConfig::new(
                    test_video_info(),
                    video_rx,
                ))
                .with_timestamps(timestamps)
                .build::<FailingVideoMuxer>(FailingVideoMuxerConfig {
                    fail_after_frame: 1,
                    fail_audio_after_frame: u64::MAX,
                })
                .await
                .expect("pipeline should build");
            let done_fut = pipeline.done_fut();

            video_tx
                .send_async(TestVideoFrame {
                    timestamp: Timestamp::Instant(timestamps.instant() + Duration::from_millis(33)),
                })
                .await
                .expect("video frame should send");
            drop(video_tx);

            let done_error = done_fut
                .await
                .expect_err("done future should fail when mux-video rejects a frame");
            assert!(
                done_error.to_string().contains("Task mux-video failed"),
                "done future should surface the mux-video task failure"
            );
            assert!(
                done_error
                    .to_string()
                    .contains("Video muxer stopped accepting frames at frame 1"),
                "done future should retain the send-failure context"
            );

            let stop_error = match pipeline.stop().await {
                Ok(_) => panic!("stop should fail when mux-video rejects a frame"),
                Err(error) => error,
            };
            assert!(
                stop_error
                    .to_string()
                    .contains("Video muxer stopped accepting frames at frame 1"),
                "stop should propagate the mux-video send failure"
            );
        }

        #[tokio::test]
        async fn audio_only_pipeline_surfaces_audio_mux_failure() {
            let temp_dir = tempfile::tempdir().expect("temp dir should be created");
            let timestamps = Timestamps::now();
            let (mut audio_tx, audio_rx) = mpsc::channel(4);
            let pipeline = OutputPipeline::builder(temp_dir.path().join("audio.ogg"))
                .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                    test_audio_info(),
                    audio_rx,
                ))
                .with_timestamps(timestamps)
                .build::<FailingAudioMuxer>(FailingAudioMuxerConfig {
                    fail_after_frame: 1,
                })
                .await
                .expect("pipeline should build");
            let done_fut = pipeline.done_fut();

            audio_tx
                .try_send(AudioFrame::new(
                    test_audio_info().empty_frame(960),
                    Timestamp::Instant(timestamps.instant() + Duration::from_millis(20)),
                ))
                .expect("audio frame should send");
            drop(audio_tx);

            let done_error = done_fut
                .await
                .expect_err("audio-only pipeline should fail when muxer rejects frame");
            assert!(
                done_error
                    .to_string()
                    .contains("Audio muxer stopped accepting frames"),
                "error should contain audio failure reason"
            );
        }

        #[cfg(target_os = "macos")]
        mod instant_audio_stop {
            use super::*;

            #[derive(Default)]
            struct Probe {
                stopped: Arc<AtomicBool>,
                fail_stop: bool,
                held: Option<AudioFrame>,
            }

            struct Source(Probe, mpsc::Sender<AudioFrame>);

            impl AudioSource for Source {
                type Config = Probe;

                fn setup(
                    probe: Probe,
                    output: mpsc::Sender<AudioFrame>,
                    _: &mut SetupCtx,
                ) -> impl Future<Output = anyhow::Result<Self>> + Send + 'static {
                    future::ready(Ok(Self(probe, output)))
                }

                fn audio_info(&self) -> AudioInfo {
                    AudioMixer::INFO
                }

                async fn finish_capture(&mut self) {
                    if let Some(frame) = self.0.held.take() {
                        self.1.try_send(frame).unwrap();
                    }
                }

                async fn stop(&mut self) -> anyhow::Result<()> {
                    self.finish_capture().await;
                    self.0.stopped.store(true, Ordering::Release);
                    anyhow::ensure!(!self.0.fail_stop, "probe shutdown failed");
                    Ok(())
                }
            }

            #[tokio::test]
            async fn live_mixed_filter_failure_reaches_completion_and_stop() {
                let temp = tempfile::tempdir().unwrap();
                let timestamps = Timestamps::now();
                let (mut bad, bad_rx) = mpsc::channel(4);
                let (mut good, good_rx) = mpsc::channel(4);
                let pipeline = OutputPipeline::builder(temp.path().join("live.ogg"))
                    .with_instant_audio_stop()
                    .with_timestamps(timestamps)
                    .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                        AudioMixer::INFO,
                        bad_rx,
                    ))
                    .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                        AudioMixer::INFO,
                        good_rx,
                    ))
                    .build::<FailingAudioMuxer>(FailingAudioMuxerConfig {
                        fail_after_frame: u64::MAX,
                    })
                    .await
                    .unwrap();
                let now = Timestamp::Instant(timestamps.instant());
                let mut invalid = AudioMixer::INFO.empty_frame(960);
                invalid.set_rate(0);
                bad.try_send(AudioFrame::new(invalid, now)).unwrap();
                good.try_send(AudioFrame::new(AudioMixer::INFO.empty_frame(960), now))
                    .unwrap();
                drop((bad, good));
                let done = tokio::time::timeout(Duration::from_secs(3), pipeline.done_fut()).await;
                let outcome = pipeline.stop_with_outcome().await.unwrap();
                let message = done
                    .expect("mixer failure did not stop capture")
                    .unwrap_err()
                    .to_string();
                assert!(
                    message.contains("source 0 filter input failed"),
                    "{message}"
                );
                assert_eq!(outcome.media_error.unwrap().to_string(), message);
                assert!(crate::instant_audio::require_uploadable(temp.path()).is_err());
            }

            #[tokio::test]
            async fn mixed_filter_failure_reaches_stop_after_both_sources_exit() {
                let temp = tempfile::tempdir().unwrap();
                let timestamps = Timestamps::now();
                let stopped = [
                    Arc::new(AtomicBool::new(false)),
                    Arc::new(AtomicBool::new(false)),
                ];
                let mut builder = OutputPipeline::builder(temp.path().join("mixed.ogg"))
                    .with_instant_audio_stop()
                    .with_timestamps(timestamps);
                for (index, stopped) in stopped.iter().enumerate() {
                    let mut frame = AudioMixer::INFO.empty_frame(960);
                    if index == 0 {
                        frame.set_rate(0);
                    }
                    builder = builder.with_audio_source::<Source>(Probe {
                        stopped: stopped.clone(),
                        fail_stop: false,
                        held: Some(AudioFrame::new(
                            frame,
                            Timestamp::Instant(timestamps.instant()),
                        )),
                    });
                }
                let pipeline = builder
                    .build::<FailingAudioMuxer>(FailingAudioMuxerConfig {
                        fail_after_frame: u64::MAX,
                    })
                    .await
                    .unwrap();
                let outcome = pipeline.stop_with_outcome().await.unwrap();
                assert!(stopped.iter().all(|flag| flag.load(Ordering::Acquire)));
                assert!(crate::instant_audio::require_uploadable(temp.path()).is_err());
                let error = outcome.media_error.expect("rejected mixed input was lost");
                assert!(
                    error.to_string().contains("source 0 filter input failed"),
                    "{error:#}"
                );
            }

            #[tokio::test]
            async fn single_and_mixed_source_errors_leave_shutdown_unconfirmed() {
                let temp = tempfile::tempdir().unwrap();
                for mixed in [false, true] {
                    for instant in [false, true] {
                        let mut builder = OutputPipeline::builder(temp.path().join("source.ogg"))
                            .with_audio_source::<Source>(Probe {
                            fail_stop: true,
                            ..Default::default()
                        });
                        if mixed {
                            builder = builder.with_audio_source::<Source>(Probe::default());
                        }
                        if instant {
                            builder = builder.with_instant_audio_stop();
                        }
                        let pipeline = builder
                            .build::<FailingAudioMuxer>(FailingAudioMuxerConfig {
                                fail_after_frame: u64::MAX,
                            })
                            .await
                            .unwrap();
                        let result = pipeline.stop_with_outcome().await;
                        if instant {
                            let Err(error) = result else {
                                panic!("source shutdown was not confirmed");
                            };
                            assert!(format!("{error:#}").contains("probe shutdown failed"));
                        } else {
                            assert!(result.unwrap().media_error.is_none());
                        }
                        crate::instant_audio::require_uploadable(temp.path()).unwrap();
                    }
                }
            }

            #[tokio::test]
            async fn drain_and_padding_failures_stop_the_source_before_reporting_loss() {
                for drain in [false, true] {
                    let temp = tempfile::tempdir().unwrap();
                    let timestamps = Timestamps::now();
                    let stopped = Arc::new(AtomicBool::new(false));
                    let pipeline = OutputPipeline::builder(temp.path().join("drain.ogg"))
                        .with_instant_audio_stop()
                        .with_timestamps(timestamps)
                        .with_audio_anchor(AudioAnchor::PipelineEpoch)
                        .with_audio_source::<Source>(Probe {
                            stopped: stopped.clone(),
                            fail_stop: false,
                            held: drain.then(|| {
                                AudioFrame::new(
                                    AudioMixer::INFO.empty_frame(960),
                                    Timestamp::Instant(timestamps.instant()),
                                )
                            }),
                        })
                        .build::<FailingAudioMuxer>(FailingAudioMuxerConfig {
                            fail_after_frame: 1,
                        })
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let outcome = pipeline.stop_with_outcome().await.unwrap();
                    assert!(stopped.load(Ordering::Acquire));
                    let message = outcome.media_error.unwrap().to_string();
                    assert!(message.contains("audio mux send failed"), "{message}");
                    assert_eq!(message.contains("tail padding"), !drain, "{message}");
                    assert!(crate::instant_audio::require_uploadable(temp.path()).is_err());
                }
            }

            #[tokio::test]
            async fn mixed_drain_rejects_an_open_output_but_allows_a_post_cutoff_frame() {
                #[derive(Copy, Clone)]
                enum Capture {
                    Active,
                    Paused,
                    Resumed,
                    Unarmed,
                }
                use Capture::*;
                for (post_cutoff, lost_frame, eof, capture, should_fail) in [
                    (false, None, false, Active, false),
                    (true, None, false, Active, false),
                    (false, Some(0), false, Active, true),
                    (false, Some(60), false, Active, false),
                    (false, Some(0), true, Active, true),
                    (false, Some(0), true, Paused, false),
                    (false, Some(0), true, Resumed, true),
                    (false, Some(0), true, Unarmed, false),
                ] {
                    let timestamps = Timestamps::now();
                    let stop = CancellationToken::new();
                    let (health, _events) = new_health_channel();
                    let mut context = SetupCtx::new(
                        health,
                        MasterClock::new(timestamps, AudioMixer::INFO.rate() as u32),
                        stop.clone(),
                        PipelineStopSignal::default(),
                    );
                    let temp = tempfile::tempdir().unwrap();
                    context.instant_audio_stop = true;
                    context.instant_content = Some(temp.path().to_owned());
                    let (mut output, mut receiver) = mpsc::channel(4);
                    let sources = (0..2)
                        .map(|_| ErasedAudioSource::new(Source(Probe::default(), output.clone())))
                        .collect();
                    let pauses = SharedWallClockPause::new(Arc::new(AtomicBool::new(false)));
                    if matches!(capture, Paused | Resumed) {
                        pauses.set_paused_at(true, timestamps.instant());
                        if matches!(capture, Resumed) {
                            pauses.set_paused_at(
                                false,
                                timestamps.instant() + Duration::from_millis(1),
                            );
                        }
                    }
                    if eof {
                        receiver.close();
                    } else {
                        stop.cancel();
                    }
                    if post_cutoff {
                        output
                            .try_send(AudioFrame::new(
                                AudioMixer::INFO.empty_frame(960),
                                Timestamp::Instant(timestamps.instant() + Duration::from_secs(60)),
                            ))
                            .unwrap();
                    }
                    let output = if let Some(offset) = lost_frame {
                        context.first_unsent_audio = Some(Arc::new(OnceLock::from(
                            Timestamp::Instant(timestamps.instant() + Duration::from_secs(offset)),
                        )));
                        drop(output);
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        None
                    } else {
                        Some(output)
                    };
                    PreparedAudioSources {
                        audio_info: AudioMixer::INFO,
                        audio_rx: receiver,
                        erased_audio_sources: sources,
                        has_wireless_source: false,
                    }
                    .configure(
                        &mut context,
                        Arc::new(Mutex::new(FailingAudioMuxer {
                            fail_after_frame: u64::MAX,
                            sent_frames: 0,
                        })),
                        stop,
                        timestamps,
                        None,
                        pauses,
                        false,
                        None,
                        matches!(capture, Unarmed).then(RecordingStartGate::new),
                        Arc::new(OnceLock::new()),
                        AudioAnchor::FirstFrame,
                    );
                    let (_, task) = context.tasks.0.pop().unwrap();
                    let result =
                        tokio::time::timeout(MIXER_STOP_TIMEOUT + Duration::from_secs(2), task)
                            .await
                            .unwrap()
                            .unwrap();
                    drop(output);
                    assert!(
                        !context
                            .capture_exit
                            .source_stop_failed
                            .load(Ordering::Acquire)
                    );
                    assert_eq!(
                        crate::instant_audio::require_uploadable(temp.path()).is_err(),
                        result.is_err()
                    );
                    if should_fail {
                        assert!(
                            result
                                .unwrap_err()
                                .to_string()
                                .contains("dropped before Stop")
                        );
                    } else if post_cutoff || lost_frame.is_some() {
                        result.unwrap();
                    } else {
                        assert!(result.unwrap_err().to_string().contains("drain deadline"));
                    }
                }
            }

            #[tokio::test]
            async fn mixed_drain_reaches_real_audio_after_five_hundred_frames() {
                let timestamps = Timestamps::now();
                tokio::time::sleep(Duration::from_millis(600)).await;
                for count in [500, 501] {
                    let temp = tempfile::tempdir().unwrap();
                    let stop = CancellationToken::new();
                    let (health, _events) = new_health_channel();
                    let mut context = SetupCtx::new(
                        health,
                        MasterClock::new(timestamps, AudioMixer::INFO.rate() as u32),
                        stop.clone(),
                        PipelineStopSignal::default(),
                    );
                    context.instant_audio_stop = true;
                    context.instant_content = Some(temp.path().to_owned());
                    let (mut output, receiver) = mpsc::channel(512);
                    let stopped = Arc::new(AtomicBool::new(false));
                    let sources = (0..2)
                        .map(|_| {
                            ErasedAudioSource::new(Source(
                                Probe {
                                    stopped: stopped.clone(),
                                    ..Default::default()
                                },
                                output.clone(),
                            ))
                        })
                        .collect();
                    stop.cancel();
                    PreparedAudioSources {
                        audio_info: AudioMixer::INFO,
                        audio_rx: receiver,
                        erased_audio_sources: sources,
                        has_wireless_source: false,
                    }
                    .configure(
                        &mut context,
                        Arc::new(Mutex::new(FailingAudioMuxer {
                            fail_after_frame: if count == 501 { 501 } else { u64::MAX },
                            sent_frames: 0,
                        })),
                        stop,
                        timestamps,
                        None,
                        SharedWallClockPause::new(Arc::new(AtomicBool::new(false))),
                        false,
                        None,
                        None,
                        Arc::new(OnceLock::new()),
                        AudioAnchor::FirstFrame,
                    );
                    tokio::time::timeout(Duration::from_secs(2), async {
                        while !stopped.load(Ordering::Acquire) {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                    for index in 0..count {
                        output
                            .try_send(AudioFrame::new(
                                AudioMixer::INFO.empty_frame(48),
                                Timestamp::Instant(
                                    timestamps.instant() + Duration::from_millis(index),
                                ),
                            ))
                            .unwrap();
                    }
                    drop(output);
                    let (_, task) = context.tasks.0.pop().unwrap();
                    let result =
                        tokio::time::timeout(MIXER_STOP_TIMEOUT + Duration::from_secs(2), task)
                            .await
                            .unwrap()
                            .unwrap();
                    if count == 501 {
                        let error = result.unwrap_err().to_string();
                        assert!(error.contains("at frame 501:"), "{error}");
                        assert!(crate::instant_audio::require_uploadable(temp.path()).is_err());
                    } else {
                        result.unwrap();
                        crate::instant_audio::require_uploadable(temp.path()).unwrap();
                    }
                }
            }

            #[tokio::test]
            async fn paused_audio_is_not_a_drain_failure() {
                let temp = tempfile::tempdir().unwrap();
                let timestamps = Timestamps::now();
                let pipeline = OutputPipeline::builder(temp.path().join("paused.ogg"))
                    .with_instant_audio_stop()
                    .with_timestamps(timestamps)
                    .with_audio_source::<Source>(Probe {
                        held: Some(AudioFrame::new(
                            AudioMixer::INFO.empty_frame(960),
                            Timestamp::Instant(timestamps.instant()),
                        )),
                        ..Default::default()
                    })
                    .build::<FailingAudioMuxer>(FailingAudioMuxerConfig {
                        fail_after_frame: u64::MAX,
                    })
                    .await
                    .unwrap();
                pipeline.pause();
                assert!(
                    pipeline
                        .stop_with_outcome()
                        .await
                        .unwrap()
                        .media_error
                        .is_none()
                );
                crate::instant_audio::require_uploadable(temp.path()).unwrap();
            }
        }

        #[tokio::test]
        async fn combined_pipeline_survives_audio_mux_failure() {
            let temp_dir = tempfile::tempdir().expect("temp dir should be created");
            let timestamps = Timestamps::now();
            let (video_tx, video_rx) = flume::bounded(4);
            let (mut audio_tx, audio_rx) = mpsc::channel(4);

            let pipeline = OutputPipeline::builder(temp_dir.path().join("combined.mp4"))
                .with_video::<ChannelVideoSource<TestVideoFrame>>(ChannelVideoSourceConfig::new(
                    test_video_info(),
                    video_rx,
                ))
                .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                    test_audio_info(),
                    audio_rx,
                ))
                .with_timestamps(timestamps)
                .build::<FailingVideoMuxer>(FailingVideoMuxerConfig {
                    fail_after_frame: u64::MAX,
                    fail_audio_after_frame: 1,
                })
                .await
                .expect("pipeline should build");

            video_tx
                .send_async(TestVideoFrame {
                    timestamp: Timestamp::Instant(timestamps.instant() + Duration::from_millis(33)),
                })
                .await
                .expect("video frame should send");

            audio_tx
                .try_send(AudioFrame::new(
                    test_audio_info().empty_frame(960),
                    Timestamp::Instant(timestamps.instant() + Duration::from_millis(20)),
                ))
                .expect("audio frame should send");

            drop(video_tx);
            drop(audio_tx);

            pipeline
                .stop()
                .await
                .expect("combined pipeline should succeed despite audio muxer failure");
        }
    }

    mod static_video_finalization {
        use super::*;

        #[derive(Clone, Copy)]
        struct StaticFrame {
            timestamp: Timestamp,
        }

        impl VideoFrame for StaticFrame {
            fn timestamp(&self) -> Timestamp {
                self.timestamp
            }

            fn duplicate(&self) -> Option<Self> {
                Some(*self)
            }
        }

        struct ObservedMuxer {
            timestamps: Arc<std::sync::Mutex<Vec<Duration>>>,
        }

        impl Muxer for ObservedMuxer {
            type Config = Arc<std::sync::Mutex<Vec<Duration>>>;

            async fn setup(
                timestamps: Self::Config,
                _output_path: PathBuf,
                _video_config: Option<VideoInfo>,
                _audio_config: Option<AudioInfo>,
                _pause_flag: Arc<AtomicBool>,
                _tasks: &mut TaskPool,
            ) -> anyhow::Result<Self> {
                Ok(Self { timestamps })
            }

            fn finish(&mut self, _timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
                Ok(Ok(()))
            }
        }

        impl VideoMuxer for ObservedMuxer {
            type VideoFrame = StaticFrame;

            fn send_video_frame(
                &mut self,
                _frame: Self::VideoFrame,
                timestamp: Duration,
            ) -> anyhow::Result<()> {
                self.timestamps.lock().unwrap().push(timestamp);
                Ok(())
            }
        }

        impl AudioMuxer for ObservedMuxer {
            fn send_audio_frame(
                &mut self,
                _frame: AudioFrame,
                _timestamp: Duration,
            ) -> anyhow::Result<()> {
                Ok(())
            }
        }

        const CHANNEL_CLOSED: &str = "mux-video stream ended (rx closed)";

        /// What the tasks of a current-thread test log while the guard lives.
        #[derive(Clone, Default)]
        struct CapturedLog(Arc<std::sync::Mutex<Vec<u8>>>);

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
            fn start() -> (Self, tracing::subscriber::DefaultGuard) {
                let log = Self::default();
                let subscriber = tracing_subscriber::fmt().with_writer(log.clone()).finish();
                (log, tracing::subscriber::set_default(subscriber))
            }

            fn contains(&self, needle: &str) -> bool {
                String::from_utf8_lossy(&self.0.lock().unwrap()).contains(needle)
            }
        }

        enum SourceEnd {
            /// The source is still open when the stop is requested.
            Open,
            /// The source's frame channel closes in the same instant as the
            /// stop request.
            ClosedWithStop,
            /// The source ends by itself, before any stop.
            ClosedBeforeStop,
        }

        async fn record_static_capture(startup_delay: Duration) -> (Vec<Duration>, Duration) {
            record_static_capture_ending(startup_delay, SourceEnd::Open).await
        }

        async fn record_static_capture_ending(
            startup_delay: Duration,
            end: SourceEnd,
        ) -> (Vec<Duration>, Duration) {
            let temp_dir = tempfile::tempdir().unwrap();
            let clock = Timestamps::now();
            tokio::time::sleep(startup_delay).await;
            let (sender, receiver) = flume::bounded(4);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp_dir.path().join("static.mp4"))
                .with_video::<ChannelVideoSource<StaticFrame>>(ChannelVideoSourceConfig::new(
                    VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30),
                    receiver,
                ))
                .with_timestamps(clock)
                .build::<ObservedMuxer>(sent.clone())
                .await
                .unwrap();

            let first_frame_at = Instant::now();
            sender
                .send_async(StaticFrame {
                    timestamp: Timestamp::Instant(first_frame_at),
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(180)).await;
            let capture_duration = first_frame_at.elapsed();
            match end {
                SourceEnd::Open => {}
                SourceEnd::ClosedWithStop => drop(sender),
                SourceEnd::ClosedBeforeStop => {
                    drop(sender);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            pipeline.stop().await.unwrap();

            let timestamps = sent.lock().unwrap().clone();
            (timestamps, capture_duration)
        }

        #[cfg(target_os = "macos")]
        mod instant_padding {
            use super::*;

            #[derive(Clone, Copy)]
            enum Capture {
                Static,
                LateFrame,
                Paused,
                Unarmed,
            }

            const REQUEST: Duration = Duration::from_millis(180);
            const REAL: Duration = Duration::from_millis(225);
            const OBSERVED: Duration = Duration::from_millis(340);
            const FRAME: Duration = Duration::from_nanos(33_333_333);

            async fn record(capture: Capture) -> Vec<Duration> {
                let temp = tempfile::tempdir().unwrap();
                let clock = Timestamps::now();
                let (sender, receiver) = flume::bounded(4);
                let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
                let pipeline = OutputPipeline::builder(temp.path().join("instant.mp4"))
                    .with_video::<ChannelVideoSource<StaticFrame>>(ChannelVideoSourceConfig::new(
                        VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30),
                        receiver,
                    ))
                    .with_timestamps(clock)
                    .build::<ObservedMuxer>(sent.clone())
                    .await
                    .unwrap();

                let first = Instant::now();
                sender
                    .send(StaticFrame {
                        timestamp: Timestamp::Instant(first),
                    })
                    .unwrap();
                let mut seen = pipeline.first_timestamp_watch();
                drop(
                    tokio::time::timeout(Duration::from_secs(3), seen.wait_for(Option::is_some))
                        .await
                        .unwrap()
                        .unwrap(),
                );
                if matches!(capture, Capture::Paused) {
                    pipeline.pause();
                }
                tokio::time::sleep_until((first + OBSERVED).into()).await;
                if !matches!(capture, Capture::Unarmed) {
                    let handled = Instant::now();
                    pipeline.request_instant_save(first + REQUEST);
                    let finish = pipeline.capture_exit.instant_video.get().unwrap();
                    assert!(finish.0.deadline >= handled + Duration::from_secs(30));
                    assert!(finish.0.deadline <= Instant::now() + Duration::from_secs(30));
                }
                if matches!(capture, Capture::LateFrame) {
                    sender
                        .send(StaticFrame {
                            timestamp: Timestamp::Instant(first + REAL),
                        })
                        .unwrap();
                }
                drop(sender);
                pipeline.stop().await.unwrap();
                sent.lock().unwrap().clone()
            }

            #[derive(Default)]
            struct Offers {
                full: usize,
                attempts: Vec<Duration>,
                accepted: Vec<Duration>,
                rejected: Option<Duration>,
            }

            struct QueueMuxer(Arc<std::sync::Mutex<Offers>>);

            impl Muxer for QueueMuxer {
                type Config = Arc<std::sync::Mutex<Offers>>;

                async fn setup(
                    config: Self::Config,
                    _: PathBuf,
                    _: Option<VideoInfo>,
                    _: Option<AudioInfo>,
                    _: Arc<AtomicBool>,
                    _: &mut TaskPool,
                ) -> anyhow::Result<Self> {
                    Ok(Self(config))
                }

                fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
                    Ok(Ok(()))
                }
            }

            impl AudioMuxer for QueueMuxer {
                fn send_audio_frame(&mut self, _: AudioFrame, _: Duration) -> anyhow::Result<()> {
                    Ok(())
                }
            }

            impl VideoMuxer for QueueMuxer {
                type VideoFrame = StaticFrame;

                fn can_retry_video_frame(&self, timestamp: Duration) -> bool {
                    self.0.lock().unwrap().rejected == Some(timestamp)
                }

                fn send_video_frame(
                    &mut self,
                    _: StaticFrame,
                    timestamp: Duration,
                ) -> anyhow::Result<()> {
                    let mut offers = self.0.lock().unwrap();
                    offers.attempts.push(timestamp);
                    if !timestamp.is_zero() && offers.full > 0 {
                        offers.full -= 1;
                        offers.rejected = Some(timestamp);
                    } else {
                        offers.rejected = None;
                        offers.accepted.push(timestamp);
                    }
                    Ok(())
                }
            }

            async fn check_full_queue(full: usize) {
                let temp = tempfile::tempdir().unwrap();
                let clock = Timestamps::now();
                let (sender, receiver) = flume::bounded(4);
                let offers = Arc::new(std::sync::Mutex::new(Offers {
                    full,
                    ..Default::default()
                }));
                let pipeline = OutputPipeline::builder(temp.path().join("queue.mp4"))
                    .with_video::<ChannelVideoSource<StaticFrame>>(ChannelVideoSourceConfig::new(
                        VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30),
                        receiver,
                    ))
                    .with_timestamps(clock)
                    .build::<QueueMuxer>(offers.clone())
                    .await
                    .unwrap();
                let first = Instant::now();
                let last = Duration::from_millis(170);
                sender
                    .send(StaticFrame {
                        timestamp: Timestamp::Instant(first),
                    })
                    .unwrap();
                tokio::time::sleep_until((first + OBSERVED).into()).await;
                pipeline.request_instant_save(first + REQUEST);
                sender
                    .send(StaticFrame {
                        timestamp: Timestamp::Instant(first + last),
                    })
                    .unwrap();
                drop(sender);
                pipeline.stop().await.unwrap();

                let offers = offers.lock().unwrap();
                assert_eq!(
                    offers.attempts.len(),
                    2 + full.min(2),
                    "{:?}",
                    offers.attempts
                );
                assert_eq!(offers.attempts[0], Duration::ZERO);
                assert!(
                    offers.attempts[1..]
                        .iter()
                        .all(|pts| pts.abs_diff(last) < Duration::from_micros(1))
                );
                assert_eq!(offers.accepted.len(), if full > 2 { 1 } else { 2 });
                assert_eq!(offers.rejected.is_some(), full > 2);
                assert!(offers.accepted.windows(2).all(|pair| pair[0] < pair[1]));
            }

            #[tokio::test]
            async fn an_admitted_picture_is_never_retried() {
                check_full_queue(0).await;
            }

            #[tokio::test]
            async fn last_picture_is_admitted_on_first_retry() {
                check_full_queue(1).await;
            }

            #[tokio::test]
            async fn last_picture_is_admitted_on_second_retry() {
                check_full_queue(2).await;
            }

            #[tokio::test]
            async fn persistent_full_never_spends_more_than_two_extra_offers() {
                check_full_queue(usize::MAX).await;
            }

            #[test]
            fn a_long_still_scene_excludes_only_pauses_before_the_earlier_cut() {
                let epoch = Instant::now();
                let at = |seconds| epoch + Duration::from_secs(seconds);
                let pause = SharedWallClockPause::new(Arc::new(AtomicBool::new(false)));
                pause.set_paused_at(true, at(120));
                pause.set_paused_at(false, at(180));
                pause.set_paused_at(true, at(601));
                pause.set_paused_at(false, at(604));
                let finish = InstantVideoFinish::new(at(600), at(635));
                let requested = finish.padding_end(at(605), epoch, &pause);
                assert_eq!(requested, Duration::from_secs(540));
                assert_eq!(
                    static_video_tail_timestamp(Duration::ZERO, requested, FRAME),
                    Some(requested.saturating_sub(FRAME))
                );
                assert_eq!(
                    finish.padding_end(at(300), epoch, &pause),
                    Duration::from_secs(240)
                );
                assert_eq!(
                    finish.padding_end(at(150), epoch, &pause),
                    Duration::from_secs(120)
                );
            }

            #[tokio::test]
            async fn delayed_save_pads_a_still_scene_only_until_requested() {
                let pts = record(Capture::Static).await;
                assert_eq!(pts.len(), 3, "{pts:?}");
                assert_eq!(pts[0], Duration::ZERO);
                assert!(
                    pts[1].abs_diff(REQUEST.saturating_sub(FRAME * 2)) < Duration::from_micros(1),
                    "{pts:?}"
                );
                assert!(
                    pts[2].abs_diff(REQUEST.saturating_sub(FRAME)) < Duration::from_micros(1),
                    "{pts:?}"
                );
            }

            #[tokio::test]
            async fn delayed_save_keeps_a_real_picture_beyond_the_request() {
                let pts = record(Capture::LateFrame).await;
                assert_eq!(pts.len(), 2, "{pts:?}");
                assert_eq!(pts[0], Duration::ZERO);
                assert!(pts[1].abs_diff(REAL) < Duration::from_micros(1), "{pts:?}");
            }

            #[tokio::test]
            async fn paused_stop_and_unarmed_capture_keep_their_tail_policy() {
                assert_eq!(record(Capture::Paused).await, vec![Duration::ZERO]);
                let pts = record(Capture::Unarmed).await;
                assert_eq!(pts.len(), 3, "{pts:?}");
                assert!(
                    pts[2] + FRAME >= OBSERVED.saturating_sub(Duration::from_millis(3)),
                    "{pts:?}"
                );
            }
        }

        /// A frame captured before the stop request but handed over so late
        /// that it is stamped from the wall clock would land after the request
        /// on the track: it is not written there either.
        #[cfg(windows)]
        #[tokio::test]
        async fn late_stop_cut_drops_a_late_frame_stamped_after_the_stop_request() {
            let temp_dir = tempfile::tempdir().unwrap();
            let cut = StopCut::default();
            let (sender, receiver) = flume::bounded(16);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = cut
                .clone()
                .scope(
                    OutputPipeline::builder(temp_dir.path().join("late.mp4"))
                        .with_video::<ChannelVideoSource<StaticFrame>>(
                            ChannelVideoSourceConfig::new(
                                VideoInfo::from_raw(
                                    cap_media_info::RawVideoFormat::Bgra,
                                    16,
                                    16,
                                    30,
                                ),
                                receiver,
                            ),
                        )
                        .with_timestamps(Timestamps::now())
                        .build::<ObservedMuxer>(sent.clone()),
                )
                .await
                .unwrap();

            let first = Instant::now();
            sender
                .send_async(StaticFrame {
                    timestamp: Timestamp::Instant(first),
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(cut.mark());
            let request = cut.instant().unwrap();
            // Captured just before the request, handed over 1.5 s later.
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            sender
                .send_async(StaticFrame {
                    timestamp: Timestamp::Instant(
                        request.checked_sub(Duration::from_millis(5)).unwrap(),
                    ),
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            pipeline.stop().await.unwrap();

            let muxed = sent.lock().unwrap().clone();
            let limit = request.duration_since(first) + Duration::from_nanos(33_333_334);
            assert!(!muxed.is_empty());
            assert!(
                muxed.iter().all(|timestamp| *timestamp <= limit),
                "nothing placed past the request plus one frame ({limit:?}): {muxed:?}"
            );
        }

        /// A Stop reaches the pipeline after the request and the source's
        /// frame channel closes with it: the still tail ends at the request.
        #[cfg(windows)]
        #[tokio::test]
        async fn late_stop_cut_bounds_the_tail_when_the_channel_closes_with_the_stop() {
            let (log, _guard) = CapturedLog::start();
            let temp_dir = tempfile::tempdir().unwrap();
            let cut = StopCut::default();
            let (sender, receiver) = flume::bounded(16);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = cut
                .clone()
                .scope(
                    OutputPipeline::builder(temp_dir.path().join("closed.mp4"))
                        .with_video::<ChannelVideoSource<StaticFrame>>(
                            ChannelVideoSourceConfig::new(
                                VideoInfo::from_raw(
                                    cap_media_info::RawVideoFormat::Bgra,
                                    16,
                                    16,
                                    30,
                                ),
                                receiver,
                            ),
                        )
                        .with_timestamps(Timestamps::now())
                        .build::<ObservedMuxer>(sent.clone()),
                )
                .await
                .unwrap();

            let first = Instant::now();
            sender
                .send_async(StaticFrame {
                    timestamp: Timestamp::Instant(first),
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(cut.mark());
            let request = cut.instant().unwrap().duration_since(first);
            tokio::time::sleep(Duration::from_millis(600)).await;
            drop(sender);
            pipeline.stop().await.unwrap();

            let muxed = sent.lock().unwrap().clone();
            assert!(log.contains(CHANNEL_CLOSED));
            assert_eq!(muxed.len(), 3, "{muxed:?}");
            let final_frame = *muxed.last().unwrap();
            assert!(final_frame > request.saturating_sub(Duration::from_millis(100)));
            assert!(
                final_frame <= request + Duration::from_nanos(33_333_334),
                "the tail ends at the request ({request:?}): {muxed:?}"
            );
        }

        /// A Stop that reaches the pipeline long after the user asked to stop
        /// keeps nothing captured after the request: frames captured before it
        /// are kept even when delivered late, later frames are dropped, and the
        /// still-screen tail ends at the request instead of at Stop.
        #[cfg(windows)]
        #[tokio::test]
        async fn late_stop_cut_keeps_no_video_captured_after_the_stop_request() {
            let temp_dir = tempfile::tempdir().unwrap();
            let cut = StopCut::default();
            let (sender, receiver) = flume::bounded(16);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = cut
                .clone()
                .scope(
                    OutputPipeline::builder(temp_dir.path().join("cut.mp4"))
                        .with_video::<ChannelVideoSource<StaticFrame>>(
                            ChannelVideoSourceConfig::new(
                                VideoInfo::from_raw(
                                    cap_media_info::RawVideoFormat::Bgra,
                                    16,
                                    16,
                                    30,
                                ),
                                receiver,
                            ),
                        )
                        .with_timestamps(Timestamps::now())
                        .build::<ObservedMuxer>(sent.clone()),
                )
                .await
                .unwrap();

            let first = Instant::now();
            sender
                .send_async(StaticFrame {
                    timestamp: Timestamp::Instant(first),
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(cut.mark());
            let request = cut.instant().unwrap();
            sender
                .send_async(StaticFrame {
                    timestamp: Timestamp::Instant(
                        request.checked_sub(Duration::from_millis(5)).unwrap(),
                    ),
                })
                .await
                .unwrap();
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(60)).await;
                sender
                    .send_async(StaticFrame {
                        timestamp: Timestamp::Instant(Instant::now()),
                    })
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            pipeline.stop().await.unwrap();

            let muxed = sent.lock().unwrap().clone();
            let frame = Duration::from_nanos(33_333_334);
            let limit = request.duration_since(first) + frame;
            assert!(
                muxed.len() >= 2,
                "frames before the request are kept: {muxed:?}"
            );
            assert!(
                muxed.iter().all(|timestamp| *timestamp <= limit),
                "nothing past the request plus one frame ({limit:?}): {muxed:?}"
            );
        }

        #[tokio::test]
        async fn primed_pipeline_discards_video_captured_before_the_start_gate_arms() {
            let temp_dir = tempfile::tempdir().unwrap();
            let gate = RecordingStartGate::new();
            let (sender, receiver) = flume::bounded(8);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp_dir.path().join("primed.mp4"))
                .with_video::<ChannelVideoSource<StaticFrame>>(ChannelVideoSourceConfig::new(
                    VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30),
                    receiver,
                ))
                .with_timestamps(Timestamps::now())
                .with_start_gate(Some(gate.clone()))
                .build::<ObservedMuxer>(sent.clone())
                .await
                .unwrap();

            for _ in 0..3 {
                sender
                    .send_async(StaticFrame {
                        timestamp: Timestamp::Instant(Instant::now()),
                    })
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert!(sent.lock().unwrap().is_empty());

            assert!(gate.arm());
            let first_admitted = Instant::now();
            for frame in 0..3u32 {
                sender
                    .send_async(StaticFrame {
                        timestamp: Timestamp::Instant(
                            first_admitted + Duration::from_millis(33 * u64::from(frame)),
                        ),
                    })
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let outcome = pipeline.stop().await.unwrap();

            match outcome.first_timestamp {
                Timestamp::Instant(instant) => assert_eq!(instant, first_admitted),
                other => panic!("unexpected first timestamp {other:?}"),
            }
            let timestamps = sent.lock().unwrap().clone();
            assert_eq!(timestamps.first(), Some(&Duration::ZERO));
            assert!(timestamps.len() >= 3, "{timestamps:?}");
        }

        /// A gated Instant pipeline, its gate armed after the pipeline epoch
        /// or (`armed_first`) 40 ms before it. Its origin is where the audio
        /// starts, the later of the two; frames are captured 20, 53 and 86 ms
        /// after it.
        async fn record_gated_instant(armed_first: bool) -> (Instant, Vec<Duration>, Timestamp) {
            let temp_dir = tempfile::tempdir().unwrap();
            let gate = RecordingStartGate::new();
            gate.set_video_origin_at_arm();
            let early_arm = armed_first.then(Timestamps::now);
            tokio::time::sleep(Duration::from_millis(40)).await;
            let epoch = Timestamps::now();
            let (sender, receiver) = flume::bounded(8);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp_dir.path().join("instant.mp4"))
                .with_video::<ChannelVideoSource<StaticFrame>>(ChannelVideoSourceConfig::new(
                    VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30),
                    receiver,
                ))
                .with_timestamps(epoch)
                .with_start_gate(Some(gate.clone()))
                .build::<ObservedMuxer>(sent.clone())
                .await
                .unwrap();

            let armed = early_arm.unwrap_or_else(Timestamps::now);
            assert!(gate.arm_at(armed));
            let origin = if armed_first { epoch } else { armed };
            // Fresh frames from 20 ms after the origin, one frame interval
            // apart, each delivered when it is captured.
            for offset_ms in [20u64, 53, 86] {
                let captured = origin.instant() + Duration::from_millis(offset_ms);
                tokio::time::sleep_until(captured.into()).await;
                sender
                    .send_async(StaticFrame {
                        timestamp: Timestamp::Instant(captured),
                    })
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(33)).await;
            let outcome = pipeline.stop().await.unwrap();
            let timestamps = sent.lock().unwrap().clone();
            (origin.instant(), timestamps, outcome.first_timestamp)
        }

        fn assert_starts_at_origin(origin: Instant, timestamps: &[Duration], first: Timestamp) {
            match first {
                Timestamp::Instant(instant) => assert_eq!(instant, origin),
                other => panic!("unexpected first timestamp {other:?}"),
            }
            assert_eq!(timestamps.first(), Some(&Duration::ZERO));
            // Later frames keep their capture times relative to the origin.
            for (index, expected_ms) in [(1, 53), (2, 86)] {
                let muxed = timestamps.get(index).copied().expect("frame muxed");
                assert!(
                    muxed.abs_diff(Duration::from_millis(expected_ms)) <= Duration::from_millis(2),
                    "{timestamps:?}"
                );
            }
        }

        #[tokio::test]
        async fn primed_instant_video_starts_at_the_arm_point() {
            let (origin, timestamps, first) = record_gated_instant(false).await;
            assert_starts_at_origin(origin, &timestamps, first);
        }

        #[tokio::test]
        async fn primed_instant_video_armed_before_the_epoch_starts_at_the_epoch() {
            let (origin, timestamps, first) = record_gated_instant(true).await;
            assert_starts_at_origin(origin, &timestamps, first);
        }

        #[tokio::test]
        async fn primed_static_screen_opens_on_the_frame_held_at_the_arm_point() {
            let temp_dir = tempfile::tempdir().unwrap();
            let gate = RecordingStartGate::new();
            gate.set_video_origin_at_arm();
            let (sender, receiver) = flume::bounded(8);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp_dir.path().join("static-primed.mp4"))
                .with_video::<ChannelVideoSource<StaticFrame>>(ChannelVideoSourceConfig::new(
                    VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30),
                    receiver,
                ))
                .with_timestamps(Timestamps::now())
                .with_start_gate(Some(gate.clone()))
                .build::<ObservedMuxer>(sent.clone())
                .await
                .unwrap();

            let before_arm = Timestamp::Instant(Instant::now());
            sender
                .send_async(StaticFrame {
                    timestamp: before_arm,
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(80)).await;
            assert!(sent.lock().unwrap().is_empty());

            let armed = Timestamps::now();
            assert!(gate.arm_at(armed));
            tokio::time::timeout(Duration::from_secs(3), async {
                while sent.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let first = Duration::from_micros(13_711);
            let second = first + Duration::from_nanos(33_333_333);
            for timestamp in [
                before_arm,
                Timestamp::Instant(armed.instant() + first),
                Timestamp::Instant(armed.instant() + second),
            ] {
                sender.send_async(StaticFrame { timestamp }).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                while sent.lock().unwrap().len() < 3 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let outcome = pipeline.stop().await.unwrap();

            match outcome.first_timestamp {
                Timestamp::Instant(instant) => assert_eq!(instant, armed.instant()),
                other => panic!("unexpected first timestamp {other:?}"),
            }
            let timestamps = sent.lock().unwrap().clone();
            assert_eq!(timestamps.first(), Some(&Duration::ZERO));
            for (actual, expected) in timestamps[1..3].iter().zip([first, second]) {
                assert!(
                    actual.abs_diff(expected) <= Duration::from_micros(1),
                    "{timestamps:?}"
                );
            }
        }

        #[tokio::test]
        async fn static_capture_finishes_with_two_nominally_spaced_frames() {
            let (timestamps, _) = record_static_capture(Duration::ZERO).await;
            assert_eq!(timestamps.len(), 3);
            let final_frame = timestamps[timestamps.len() - 1];
            let penultimate_frame = timestamps[timestamps.len() - 2];
            assert_eq!(
                final_frame.saturating_sub(penultimate_frame),
                Duration::from_nanos(33_333_333)
            );
            assert!(final_frame > Duration::from_millis(100));
        }

        #[tokio::test]
        async fn static_tail_excludes_source_initialization_delay() {
            let (timestamps, capture_duration) =
                record_static_capture(Duration::from_secs(1)).await;
            assert_eq!(timestamps.first(), Some(&Duration::ZERO));
            let final_frame = *timestamps.last().unwrap();
            assert!(final_frame > capture_duration.saturating_sub(Duration::from_millis(100)));
            assert!(final_frame < capture_duration.saturating_add(Duration::from_millis(250)));
        }

        /// The source closes its frame channel in the same instant as the
        /// stop request, so the mux task meets the closed channel and the
        /// cancellation together. That is still a requested stop.
        #[cfg(not(target_os = "linux"))]
        #[tokio::test]
        async fn static_capture_keeps_its_tail_when_the_channel_closes_with_the_stop() {
            let (log, _guard) = CapturedLog::start();
            let (timestamps, capture_duration) =
                record_static_capture_ending(Duration::ZERO, SourceEnd::ClosedWithStop).await;
            assert!(
                log.contains(CHANNEL_CLOSED),
                "the mux task must meet the closed channel before the cancellation"
            );
            assert_eq!(timestamps.len(), 3, "{timestamps:?}");
            let final_frame = *timestamps.last().unwrap();
            assert!(final_frame > capture_duration.saturating_sub(Duration::from_millis(100)));
            assert!(final_frame < capture_duration.saturating_add(Duration::from_millis(250)));
        }

        /// Linux ends the track as 0.6.3 did: a channel that closes with the
        /// stop adds no still tail.
        #[cfg(target_os = "linux")]
        #[tokio::test]
        async fn on_linux_a_channel_that_closes_with_the_stop_adds_no_tail() {
            let (log, _guard) = CapturedLog::start();
            let (timestamps, _) =
                record_static_capture_ending(Duration::ZERO, SourceEnd::ClosedWithStop).await;
            assert!(
                log.contains(CHANNEL_CLOSED),
                "the mux task must meet the closed channel before the cancellation"
            );
            assert_eq!(timestamps, vec![Duration::ZERO]);
        }

        #[tokio::test]
        async fn a_source_that_ended_before_the_stop_gets_no_tail() {
            let (log, _guard) = CapturedLog::start();
            let (timestamps, _) =
                record_static_capture_ending(Duration::ZERO, SourceEnd::ClosedBeforeStop).await;
            assert!(log.contains(CHANNEL_CLOSED));
            assert_eq!(timestamps, vec![Duration::ZERO]);
        }
    }

    mod blocking_thread_finish {
        use super::*;

        #[test]
        fn returns_clean_when_thread_exits_successfully() {
            let handle = std::thread::spawn(|| Ok(()));

            match wait_for_blocking_thread_finish(handle, Duration::from_millis(100), "test-worker")
            {
                BlockingThreadFinish::Clean => {}
                BlockingThreadFinish::Failed(error) => {
                    panic!("expected clean shutdown, got failure: {error:#}");
                }
                BlockingThreadFinish::TimedOut(error) => {
                    panic!("expected clean shutdown, got timeout: {error:#}");
                }
            }
        }

        #[test]
        fn returns_failure_when_thread_returns_error() {
            let handle = std::thread::spawn(|| Err(anyhow!("encoder worker failed")));

            match wait_for_blocking_thread_finish(handle, Duration::from_millis(100), "test-worker")
            {
                BlockingThreadFinish::Failed(error) => {
                    assert!(
                        error.to_string().contains("encoder worker failed"),
                        "error should include the worker failure reason"
                    );
                }
                BlockingThreadFinish::Clean => {
                    panic!("expected failure when worker returns an error");
                }
                BlockingThreadFinish::TimedOut(error) => {
                    panic!("expected failure, got timeout: {error:#}");
                }
            }
        }

        #[test]
        fn reaped_subprocess_failure_is_media_error_only_after_thread_join() {
            let handle = std::thread::spawn(|| {
                Err(anyhow::Error::new(
                    crate::output_pipeline::oop_muxer::MuxerSubprocessFinishError::Reaped(
                        crate::output_pipeline::oop_muxer::MuxerSubprocessError::Crashed(
                            "test subprocess exit".into(),
                        ),
                    ),
                ))
            });
            let thread_result =
                wait_for_blocking_thread_finish(handle, Duration::from_millis(100), "test-worker");
            let media_error = resolve_oop_thread_finish(thread_result)
                .expect("joined worker failure should use the media result")
                .expect_err("reaped subprocess failure should remain visible");

            assert!(
                media_error
                    .chain()
                    .any(|cause| cause.downcast_ref::<OopMediaFailureAfterJoin>().is_some())
            );
        }

        #[test]
        fn unconfirmed_subprocess_failure_is_not_joined_media_error() {
            let handle = std::thread::spawn(|| {
                Err(anyhow::Error::new(
                    crate::output_pipeline::oop_muxer::MuxerSubprocessFinishError::Unconfirmed(
                        anyhow!("wait failed"),
                    ),
                ))
            });
            let thread_result =
                wait_for_blocking_thread_finish(handle, Duration::from_millis(100), "test-worker");
            let error = resolve_oop_thread_finish(thread_result)
                .expect_err("unconfirmed subprocess must use the outer error");

            assert!(
                !error
                    .chain()
                    .any(|cause| cause.downcast_ref::<OopMediaFailureAfterJoin>().is_some())
            );
        }

        #[test]
        fn returns_timeout_when_thread_does_not_exit_in_time() {
            // The worker blocks until released, so it can never beat the
            // timeout however unfairly a loaded machine schedules threads.
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let handle = std::thread::spawn(move || {
                let _ = release_rx.recv();
                Ok(())
            });
            let _release_tx = release_tx;

            match wait_for_blocking_thread_finish(handle, Duration::from_millis(5), "test-worker") {
                BlockingThreadFinish::TimedOut(error) => {
                    assert!(
                        error
                            .to_string()
                            .contains("test-worker did not finish within"),
                        "error should include the timeout reason"
                    );
                }
                BlockingThreadFinish::Clean => {
                    panic!("expected timeout when worker exceeds deadline");
                }
                BlockingThreadFinish::Failed(error) => {
                    panic!("expected timeout, got failure: {error:#}");
                }
            }
        }

        #[test]
        fn timeout_cleanup_reports_late_success() {
            let handle = std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(25));
                Ok(())
            });

            let cleanup_rx = spawn_blocking_thread_timeout_cleanup(handle, "test-worker");
            let result = cleanup_rx
                .recv_timeout(Duration::from_millis(250))
                .expect("cleanup worker should report eventual completion");

            result.expect("cleanup worker should observe a clean exit");
        }

        #[test]
        fn timeout_cleanup_reports_late_failure() {
            let handle = std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(25));
                Err(anyhow!("late worker failure"))
            });

            let cleanup_rx = spawn_blocking_thread_timeout_cleanup(handle, "test-worker");
            let error = cleanup_rx
                .recv_timeout(Duration::from_millis(250))
                .expect("cleanup worker should report eventual completion")
                .expect_err("cleanup worker should surface a late failure");

            assert!(
                error.to_string().contains("late worker failure"),
                "error should include the late worker failure"
            );
        }
    }

    mod stall_send_budget {
        use super::*;

        fn drain_health_events(rx: &mut HealthReceiver) -> Vec<PipelineHealthEvent> {
            let mut events = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
            events
        }

        #[test]
        fn flume_send_succeeds_without_stall_when_channel_has_room() {
            let (tx, _rx) = flume::bounded::<u32>(4);
            let (health_tx, mut health_rx) = new_health_channel();

            let outcome = send_with_stall_budget_flume(&tx, 42, "test-source", &health_tx);

            assert_eq!(outcome, StallSendOutcome::Sent);
            assert!(drain_health_events(&mut health_rx).is_empty());
        }

        #[test]
        fn flume_send_recovers_before_budget_when_receiver_drains() {
            let (tx, rx) = flume::bounded::<u32>(1);
            tx.try_send(1).expect("priming send should succeed");
            let (health_tx, mut health_rx) = new_health_channel();
            let budget = Duration::from_secs(5);

            let drain_handle = std::thread::spawn(move || {
                assert_eq!(rx.recv().expect("receiver should drain priming value"), 1);
                rx
            });

            let outcome =
                send_with_stall_budget_flume_for(&tx, 2, "test-source", &health_tx, budget);

            let rx = drain_handle.join().unwrap();
            assert_eq!(outcome, StallSendOutcome::Sent);
            assert_eq!(rx.recv().expect("recovered send should be queued"), 2);
            assert!(
                drain_health_events(&mut health_rx).is_empty(),
                "Stalled must not be emitted when send completes within budget"
            );
        }

        #[test]
        fn flume_send_stalls_and_drops_when_budget_expires() {
            let (tx, _rx) = flume::bounded::<u32>(1);
            tx.try_send(1).expect("priming send should succeed");
            let (health_tx, mut health_rx) = new_health_channel();

            let outcome = send_with_stall_budget_flume(&tx, 2, "screen-video", &health_tx);

            match outcome {
                StallSendOutcome::StalledAndDropped { waited_ms } => {
                    assert!(
                        waited_ms >= STALL_BUDGET_MS,
                        "expected waited_ms >= {STALL_BUDGET_MS}, got {waited_ms}"
                    );
                }
                other => panic!("expected StalledAndDropped, got {other:?}"),
            }

            let events = drain_health_events(&mut health_rx);
            assert_eq!(events.len(), 1, "exactly one Stalled event expected");
            match &events[0] {
                PipelineHealthEvent::Stalled { source, waited_ms } => {
                    assert_eq!(source, "screen-video");
                    assert!(
                        *waited_ms >= STALL_BUDGET_MS,
                        "event waited_ms must reflect budget ({waited_ms})"
                    );
                }
                other => panic!("expected Stalled event, got {other:?}"),
            }
        }

        #[test]
        fn flume_send_disconnected_returns_disconnected_without_stall() {
            let (tx, rx) = flume::bounded::<u32>(1);
            drop(rx);
            let (health_tx, mut health_rx) = new_health_channel();

            let outcome = send_with_stall_budget_flume(&tx, 1, "test-source", &health_tx);

            assert_eq!(outcome, StallSendOutcome::Disconnected);
            assert!(
                drain_health_events(&mut health_rx).is_empty(),
                "Disconnected must not emit Stalled"
            );
        }

        #[test]
        fn futures_mpsc_send_succeeds_without_stall_when_channel_has_room() {
            let (mut tx, _rx) = mpsc::channel::<u32>(4);
            let (health_tx, mut health_rx) = new_health_channel();

            let outcome = send_with_stall_budget_futures(&mut tx, 42, "test-source", &health_tx);

            assert_eq!(outcome, StallSendOutcome::Sent);
            assert!(drain_health_events(&mut health_rx).is_empty());
        }

        #[test]
        fn futures_mpsc_send_stalls_and_drops_when_budget_expires() {
            let (mut tx, _rx) = mpsc::channel::<u32>(0);
            tx.try_send(1)
                .expect("priming send should fill zero-buf channel");
            let (health_tx, mut health_rx) = new_health_channel();

            let outcome =
                send_with_stall_budget_futures(&mut tx, 2, "screen-system-audio", &health_tx);

            match outcome {
                StallSendOutcome::StalledAndDropped { waited_ms } => {
                    assert!(
                        waited_ms >= STALL_BUDGET_MS,
                        "expected waited_ms >= {STALL_BUDGET_MS}, got {waited_ms}"
                    );
                }
                other => panic!("expected StalledAndDropped, got {other:?}"),
            }

            let events = drain_health_events(&mut health_rx);
            assert_eq!(events.len(), 1);
            match &events[0] {
                PipelineHealthEvent::Stalled { source, .. } => {
                    assert_eq!(source, "screen-system-audio");
                }
                other => panic!("expected Stalled, got {other:?}"),
            }
        }

        const _STALL_BUDGET_BOUNDS_CHECK: () = {
            assert!(
                STALL_BUDGET_MS >= 10 && STALL_BUDGET_MS <= 500,
                "STALL_BUDGET_MS must be within a sane 10-500ms range"
            );
        };
    }

    mod video_start_gate {
        use super::*;
        use cap_media_info::AudioInfo;

        const TEST_SAMPLE_RATE: u32 = 48_000;
        const TEST_CHANNELS: usize = 2;

        fn test_audio_info() -> AudioInfo {
            AudioInfo {
                sample_format: ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed),
                sample_rate: TEST_SAMPLE_RATE,
                channels: TEST_CHANNELS,
                time_base: ffmpeg::Rational::new(1, TEST_SAMPLE_RATE as i32),
                buffer_size: 1024,
                is_wireless_transport: false,
            }
        }

        fn make_test_frame(info: &AudioInfo, samples: usize, fill: f32) -> ffmpeg::frame::Audio {
            let mut frame =
                ffmpeg::frame::Audio::new(info.sample_format, samples, info.channel_layout());
            frame.set_rate(info.sample_rate);
            let plane = frame.data_mut(0);
            let bytes = fill.to_ne_bytes();
            for i in 0..(samples * info.channels) {
                let off = i * 4;
                plane[off..off + 4].copy_from_slice(&bytes);
            }
            frame
        }

        #[test]
        fn gate_publishes_exactly_once() {
            let gate = VideoStartGate::new();
            assert!(!gate.is_armed());
            gate.publish(12_345);
            assert!(gate.is_armed());
            assert_eq!(gate.start_ns_if_armed(), Some(12_345));

            gate.publish(99_999);
            assert_eq!(gate.start_ns_if_armed(), Some(12_345));
        }

        #[tokio::test(flavor = "current_thread")]
        async fn video_start_gate_wakes_registered_waiter_without_timeout() {
            use std::future::Future as _;
            let gate = VideoStartGate::new();
            let mut wait = Box::pin(gate.wait_with_timeout(Duration::from_secs(60)));
            let waker = futures::task::noop_waker();
            let mut cx = std::task::Context::from_waker(&waker);
            assert!(wait.as_mut().poll(&mut cx).is_pending());

            gate.publish(42_000);
            assert_eq!(
                wait.as_mut().poll(&mut cx),
                std::task::Poll::Ready(Some(42_000))
            );
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn video_start_gate_never_returns_zero_or_misses_wakeup() {
            for iter in 0..500u64 {
                let expected = 123_456_789 + iter;
                let gate = VideoStartGate::new();
                let pub_gate = gate.clone();
                let publisher = std::thread::spawn(move || {
                    pub_gate.publish(expected);
                });
                let started = std::time::Instant::now();
                let got = gate.wait_with_timeout(Duration::from_secs(5)).await;
                let elapsed = started.elapsed();
                publisher.join().unwrap();
                assert_eq!(got, Some(expected), "iter={iter}");
                assert!(
                    elapsed < Duration::from_secs(2),
                    "iter={iter} waited {elapsed:?} (missed wakeup)"
                );
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn gate_wait_returns_immediately_when_already_armed() {
            let gate = VideoStartGate::new();
            gate.publish(7_777);
            let v = gate
                .wait_with_timeout(Duration::from_millis(10))
                .await
                .expect("armed gate returns value without waiting");
            assert_eq!(v, 7_777);
        }

        #[tokio::test(flavor = "current_thread")]
        async fn gate_wait_times_out_when_never_armed() {
            let gate = VideoStartGate::new();
            let r = gate.wait_with_timeout(Duration::from_millis(5)).await;
            assert!(r.is_none());
        }

        #[tokio::test(flavor = "current_thread")]
        async fn gate_wait_wakes_on_publish() {
            let gate = VideoStartGate::new();
            let gate_clone = gate.clone();

            let publisher = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                gate_clone.publish(42);
            });

            let v = gate
                .wait_with_timeout(Duration::from_secs(5))
                .await
                .expect("wait should return once publisher runs");
            publisher.await.unwrap();
            assert_eq!(v, 42);
        }

        #[test]
        fn trim_audio_frame_front_basic_packed() {
            let info = test_audio_info();
            let frame = make_test_frame(&info, 1024, 1.0);
            let trimmed =
                trim_audio_frame_front(&frame, 256).expect("trim should succeed for 256/1024");
            assert_eq!(trimmed.samples(), 768);
            assert_eq!(trimmed.rate(), TEST_SAMPLE_RATE);
            assert_eq!(trimmed.channels() as usize, TEST_CHANNELS);
        }

        #[test]
        fn trim_audio_frame_front_full_drop_returns_none() {
            let info = test_audio_info();
            let frame = make_test_frame(&info, 64, 1.0);
            let trimmed = trim_audio_frame_front(&frame, 64);
            assert!(trimmed.is_none(), "trimming all samples must return None");
            let trimmed_all = trim_audio_frame_front(&frame, 100);
            assert!(trimmed_all.is_none());
        }

        #[test]
        fn trim_audio_frame_front_zero_is_clone() {
            let info = test_audio_info();
            let frame = make_test_frame(&info, 512, 1.0);
            let trimmed =
                trim_audio_frame_front(&frame, 0).expect("zero trim must clone and succeed");
            assert_eq!(trimmed.samples(), 512);
        }

        #[test]
        fn ns_to_sample_count_maps_correctly() {
            assert_eq!(ns_to_sample_count(0, 48_000), 0);
            assert_eq!(
                ns_to_sample_count(1_000_000_000, 48_000),
                48_000,
                "1s → sample_rate samples"
            );
            assert_eq!(
                ns_to_sample_count(1_000_000, 48_000),
                48,
                "1ms at 48kHz is 48 samples"
            );
            assert_eq!(ns_to_sample_count(500_000_000, 0), 0);
        }

        #[tokio::test(flavor = "current_thread")]
        async fn apply_gate_audio_leads_trims_front() {
            let info = test_audio_info();
            let master_clock = MasterClock::new(Timestamps::now(), TEST_SAMPLE_RATE);
            let start = master_clock.start_instant();
            let gate = VideoStartGate::new();

            let video_start_ns: u64 = 20_000_000;
            gate.publish(video_start_ns);

            let audio_ts = Timestamp::Instant(start);
            let frame = AudioFrame::new(make_test_frame(&info, 2048, 0.0), audio_ts);
            let mut generator = AudioTimestampGenerator::from_master_clock(master_clock.clone());

            let action = apply_video_start_gate(
                &gate,
                &frame,
                &master_clock,
                &mut generator,
                info.sample_rate,
            )
            .await;

            match action {
                VideoStartGateAction::UseFrame(new_frame) => {
                    let expected_trim =
                        ns_to_sample_count(video_start_ns, info.sample_rate) as usize;
                    assert_eq!(new_frame.inner.samples(), 2048 - expected_trim);
                    // Timestamp must be advanced by the trim so that mic_start_time in
                    // metadata reflects the first committed sample, preventing the editor
                    // from double-counting the same gap as a skip offset.
                    let trim_duration = Duration::from_nanos(
                        expected_trim as u64 * 1_000_000_000 / info.sample_rate as u64,
                    );
                    let expected_ts = Timestamp::Instant(start + trim_duration);
                    assert_eq!(
                        new_frame
                            .timestamp
                            .signed_duration_since_secs(master_clock.timestamps()),
                        expected_ts.signed_duration_since_secs(master_clock.timestamps()),
                        "gate UseFrame timestamp must be advanced past the trimmed samples"
                    );
                }
                other => panic!("expected UseFrame when audio leads, got {other:?}"),
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn apply_gate_audio_leads_full_frame_drop() {
            let info = test_audio_info();
            let master_clock = MasterClock::new(Timestamps::now(), TEST_SAMPLE_RATE);
            let start = master_clock.start_instant();
            let gate = VideoStartGate::new();

            let video_start_ns: u64 = 200_000_000;
            gate.publish(video_start_ns);

            let audio_ts = Timestamp::Instant(start);
            let frame = AudioFrame::new(make_test_frame(&info, 512, 0.0), audio_ts);
            let mut generator = AudioTimestampGenerator::from_master_clock(master_clock.clone());

            let action = apply_video_start_gate(
                &gate,
                &frame,
                &master_clock,
                &mut generator,
                info.sample_rate,
            )
            .await;

            assert!(
                matches!(action, VideoStartGateAction::DropFrame),
                "a 200ms offset against 512-sample frame must drop the frame"
            );
        }

        #[tokio::test(flavor = "current_thread")]
        async fn apply_gate_video_leads_advances_timeline() {
            let info = test_audio_info();
            let master_clock = MasterClock::new(Timestamps::now(), TEST_SAMPLE_RATE);
            let start = master_clock.start_instant();
            let gate = VideoStartGate::new();

            gate.publish(0);

            let audio_offset_ms = 15u64;
            let audio_ts = Timestamp::Instant(start + Duration::from_millis(audio_offset_ms));
            let frame = AudioFrame::new(make_test_frame(&info, 1024, 0.0), audio_ts);
            let mut generator = AudioTimestampGenerator::from_master_clock(master_clock.clone());
            let before = generator.total_samples;

            let action = apply_video_start_gate(
                &gate,
                &frame,
                &master_clock,
                &mut generator,
                info.sample_rate,
            )
            .await;

            assert!(
                matches!(action, VideoStartGateAction::Passthrough),
                "video-leads should passthrough with generator advance, got {action:?}"
            );
            let expected_samples =
                ns_to_sample_count(audio_offset_ms * 1_000_000, info.sample_rate);
            assert_eq!(generator.total_samples - before, expected_samples);
        }

        #[tokio::test(flavor = "current_thread")]
        async fn apply_gate_offset_beyond_limit_passthrough() {
            let info = test_audio_info();
            let master_clock = MasterClock::new(Timestamps::now(), TEST_SAMPLE_RATE);
            let start = master_clock.start_instant();
            let gate = VideoStartGate::new();

            gate.publish(AV_START_ALIGNMENT_LIMIT_NS + 1_000_000);

            let audio_ts = Timestamp::Instant(start);
            let frame = AudioFrame::new(make_test_frame(&info, 2048, 0.0), audio_ts);
            let mut generator = AudioTimestampGenerator::from_master_clock(master_clock.clone());

            let action = apply_video_start_gate(
                &gate,
                &frame,
                &master_clock,
                &mut generator,
                info.sample_rate,
            )
            .await;

            assert!(
                matches!(action, VideoStartGateAction::Passthrough),
                "offset beyond AV_START_ALIGNMENT_LIMIT_NS must passthrough"
            );
        }

        const _AV_ALIGNMENT_LIMIT_BOUNDS: () = {
            assert!(
                AV_START_ALIGNMENT_LIMIT_NS >= 50_000_000
                    && AV_START_ALIGNMENT_LIMIT_NS <= 5_000_000_000,
                "AV_START_ALIGNMENT_LIMIT_NS must be within 50ms..5s"
            );
        };

        #[tokio::test(flavor = "current_thread")]
        async fn apply_gate_dropframe_retries_on_next_frame_not_consumed() {
            let info = test_audio_info();
            let master_clock = MasterClock::new(Timestamps::now(), TEST_SAMPLE_RATE);
            let start = master_clock.start_instant();
            let gate = VideoStartGate::new();

            let video_start_ns: u64 = 200_000_000;
            gate.publish(video_start_ns);

            let small_frame =
                AudioFrame::new(make_test_frame(&info, 512, 0.0), Timestamp::Instant(start));
            let mut generator = AudioTimestampGenerator::from_master_clock(master_clock.clone());

            let action = apply_video_start_gate(
                &gate,
                &small_frame,
                &master_clock,
                &mut generator,
                info.sample_rate,
            )
            .await;
            assert!(
                matches!(action, VideoStartGateAction::DropFrame),
                "sanity: 200ms offset on 512-sample frame must DropFrame"
            );

            let big_frame_offset_ms = 200u64;
            let next_ts = Timestamp::Instant(start + Duration::from_millis(big_frame_offset_ms));
            let big_frame = AudioFrame::new(make_test_frame(&info, 20_000, 0.0), next_ts);

            let action2 = apply_video_start_gate(
                &gate,
                &big_frame,
                &master_clock,
                &mut generator,
                info.sample_rate,
            )
            .await;
            match action2 {
                VideoStartGateAction::Passthrough | VideoStartGateAction::UseFrame(_) => {}
                VideoStartGateAction::DropFrame => panic!(
                    "gate must still be applicable on next frame after a DropFrame; \
                     this guards the 2026-04-20 gate_applied regression"
                ),
            }
        }

        #[derive(Clone, Debug, PartialEq, Eq)]
        struct SentAudioFrame {
            samples: usize,
            timestamp: Duration,
        }

        struct RecordingAudioMuxer {
            sent: Arc<std::sync::Mutex<Vec<SentAudioFrame>>>,
            pcm: Option<Arc<std::sync::Mutex<Vec<[f32; 2]>>>>,
        }

        impl Muxer for RecordingAudioMuxer {
            type Config = Arc<std::sync::Mutex<Vec<SentAudioFrame>>>;

            async fn setup(
                config: Self::Config,
                _output_path: PathBuf,
                _video_config: Option<VideoInfo>,
                _audio_config: Option<AudioInfo>,
                _pause_flag: Arc<AtomicBool>,
                _tasks: &mut TaskPool,
            ) -> anyhow::Result<Self>
            where
                Self: Sized,
            {
                Ok(Self {
                    sent: config,
                    pcm: None,
                })
            }

            fn finish(&mut self, _timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
                Ok(Ok(()))
            }
        }

        impl AudioMuxer for RecordingAudioMuxer {
            fn send_audio_frame(
                &mut self,
                frame: AudioFrame,
                timestamp: Duration,
            ) -> anyhow::Result<()> {
                if let Some(pcm) = &self.pcm {
                    let mut pcm = pcm.lock().unwrap();
                    pcm.extend(
                        frame.inner.data(0)[..frame.inner.samples() * 8]
                            .chunks_exact(8)
                            .map(|pair| {
                                [
                                    f32::from_le_bytes(pair[..4].try_into().unwrap()),
                                    f32::from_le_bytes(pair[4..].try_into().unwrap()),
                                ]
                            }),
                    );
                }
                self.sent.lock().unwrap().push(SentAudioFrame {
                    samples: frame.inner.samples(),
                    timestamp,
                });
                Ok(())
            }
        }

        struct StopFrameSource {
            output: mpsc::Sender<AudioFrame>,
            final_frame: Option<AudioFrame>,
        }

        impl AudioSource for StopFrameSource {
            type Config = Option<AudioFrame>;

            fn setup(
                final_frame: Self::Config,
                output: mpsc::Sender<AudioFrame>,
                _: &mut SetupCtx,
            ) -> impl Future<Output = anyhow::Result<Self>> + Send + 'static {
                std::future::ready(Ok(Self {
                    output,
                    final_frame,
                }))
            }

            fn audio_info(&self) -> AudioInfo {
                AudioMixer::INFO
            }

            async fn stop(&mut self) -> anyhow::Result<()> {
                if let Some(frame) = self.final_frame.take() {
                    self.output.send(frame).await?;
                }
                Ok(())
            }
        }

        #[tokio::test]
        async fn mixed_pipeline_stop_receives_audio_delivered_during_source_stop() {
            let temp = tempfile::tempdir().unwrap();
            let timestamps = Timestamps::now();
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp.path().join("mixed-stop.ogg"))
                .with_timestamps(timestamps)
                .with_audio_source::<StopFrameSource>(None)
                .with_audio_source::<StopFrameSource>(Some(AudioFrame::new(
                    AudioMixer::INFO.empty_frame(4_800),
                    Timestamp::Instant(timestamps.instant()),
                )))
                .build::<RecordingAudioMuxer>(sent.clone())
                .await
                .unwrap();
            // The 100 ms frame was captured entirely before Stop.
            tokio::time::sleep_until((timestamps.instant() + Duration::from_millis(150)).into())
                .await;
            tokio::time::timeout(Duration::from_secs(3), pipeline.stop())
                .await
                .unwrap()
                .unwrap();
            let frames = sent.lock().unwrap();
            // The delivered frame is the only audio, so the track starts with
            // it and is then padded with silence out to Stop.
            assert_eq!(frames[0].timestamp, Duration::ZERO);
            assert!(frames.iter().map(|frame| frame.samples).sum::<usize>() >= 4_800);
        }

        struct HeldFrameSource {
            output: mpsc::Sender<AudioFrame>,
            held: Option<AudioFrame>,
        }

        impl AudioSource for HeldFrameSource {
            type Config = AudioFrame;

            fn setup(
                held: Self::Config,
                output: mpsc::Sender<AudioFrame>,
                _: &mut SetupCtx,
            ) -> impl Future<Output = anyhow::Result<Self>> + Send + 'static {
                std::future::ready(Ok(Self {
                    output,
                    held: Some(held),
                }))
            }

            fn audio_info(&self) -> AudioInfo {
                AudioMixer::INFO
            }

            async fn finish_capture(&mut self) {
                if let Some(frame) = self.held.take() {
                    self.output.send(frame).await.unwrap();
                }
            }
        }

        #[tokio::test]
        async fn single_source_stop_keeps_audio_the_source_still_held() {
            let temp = tempfile::tempdir().unwrap();
            let timestamps = Timestamps::now();
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp.path().join("held-stop.ogg"))
                .with_timestamps(timestamps)
                .with_audio_source::<HeldFrameSource>(AudioFrame::new(
                    AudioMixer::INFO.empty_frame(4_800),
                    Timestamp::Instant(timestamps.instant()),
                ))
                .build::<RecordingAudioMuxer>(sent.clone())
                .await
                .unwrap();
            tokio::time::sleep_until((timestamps.instant() + Duration::from_millis(150)).into())
                .await;
            tokio::time::timeout(Duration::from_secs(3), pipeline.stop())
                .await
                .unwrap()
                .unwrap();
            let frames = sent.lock().unwrap();
            assert!(
                frames.iter().map(|frame| frame.samples).sum::<usize>() >= 4_800,
                "audio handed over at Stop was not muxed: {:?}",
                frames.iter().map(|frame| frame.samples).collect::<Vec<_>>()
            );
        }

        /// A Stop that reaches the pipeline long after the user asked to stop
        /// keeps no audio captured after the request, and the silence that
        /// carries a track out to Stop ends at the request instead.
        #[cfg(windows)]
        #[tokio::test]
        async fn late_stop_cut_keeps_no_audio_captured_after_the_stop_request() {
            let temp = tempfile::tempdir().unwrap();
            let timestamps = Timestamps::now();
            let cut = StopCut::default();
            let (mut sender, receiver) = mpsc::channel(8);
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = cut
                .clone()
                .scope(
                    OutputPipeline::builder(temp.path().join("cut.ogg"))
                        .with_timestamps(timestamps)
                        .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                            AudioMixer::INFO,
                            receiver,
                        ))
                        .build::<RecordingAudioMuxer>(sent.clone()),
                )
                .await
                .unwrap();

            sender
                .send(AudioFrame::new(
                    AudioMixer::INFO.empty_frame(4_800),
                    Timestamp::Instant(timestamps.instant()),
                ))
                .await
                .unwrap();
            tokio::time::sleep_until((timestamps.instant() + Duration::from_millis(150)).into())
                .await;
            assert!(cut.mark());
            let request = cut.instant().unwrap();
            sender
                .send(AudioFrame::new(
                    AudioMixer::INFO.empty_frame(4_800),
                    Timestamp::Instant(request + Duration::from_millis(300)),
                ))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(700)).await;
            tokio::time::timeout(Duration::from_secs(3), pipeline.stop())
                .await
                .unwrap()
                .unwrap();

            let frames = sent.lock().unwrap();
            let rate = f64::from(AudioMixer::INFO.sample_rate);
            let end = frames
                .iter()
                .map(|frame| frame.timestamp + Duration::from_secs_f64(frame.samples as f64 / rate))
                .max()
                .unwrap();
            let limit = request.duration_since(timestamps.instant()) + STOP_CUT_AUDIO_TOLERANCE;
            assert!(
                end <= limit + Duration::from_millis(5),
                "the track ends at the request plus one buffer ({limit:?}), not at Stop: {end:?}"
            );
        }

        struct AudioTimelineHarness {
            info: AudioInfo,
            timestamps: Timestamps,
            master_clock: Arc<MasterClock>,
            muxer: Arc<Mutex<RecordingAudioMuxer>>,
            sent: Arc<std::sync::Mutex<Vec<SentAudioFrame>>>,
            pcm: Arc<std::sync::Mutex<Vec<[f32; 2]>>>,
            capture_time_pause: bool,
            health_tx: HealthSender,
            shared_pause: SharedWallClockPause,
            timestamp_generator: AudioTimestampGenerator,
            gap_tracker: AudioGapTracker,
            gate_applied: bool,
            start_gate: Option<RecordingStartGate>,
            held_before_start: u64,
            start_admitted: bool,
            first_tx: Option<oneshot::Sender<Timestamp>>,
            frame_count: u64,
            dropped_during_pause: u64,
            anchor: AudioAnchor,
        }

        impl AudioTimelineHarness {
            fn new() -> Self {
                let info = test_audio_info();
                let timestamps = Timestamps::now();
                let master_clock = MasterClock::new(timestamps, TEST_SAMPLE_RATE);
                let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
                let pcm = Arc::new(std::sync::Mutex::new(Vec::new()));
                let muxer = Arc::new(Mutex::new(RecordingAudioMuxer {
                    sent: sent.clone(),
                    pcm: None,
                }));
                let (health_tx, _) = new_health_channel();
                let shared_pause = SharedWallClockPause::new(Arc::new(AtomicBool::new(false)));

                Self {
                    info,
                    timestamps,
                    master_clock: master_clock.clone(),
                    muxer,
                    sent,
                    pcm,
                    capture_time_pause: false,
                    health_tx,
                    shared_pause,
                    timestamp_generator: AudioTimestampGenerator::from_master_clock(master_clock),
                    gap_tracker: AudioGapTracker::new(false, timestamps),
                    gate_applied: true,
                    start_gate: None,
                    held_before_start: 0,
                    start_admitted: false,
                    first_tx: None,
                    frame_count: 0,
                    dropped_during_pause: 0,
                    anchor: AudioAnchor::FirstFrame,
                }
            }

            fn primed(start_gate: RecordingStartGate) -> Self {
                Self {
                    start_gate: Some(start_gate),
                    ..Self::new()
                }
            }

            fn new_epoch_anchored() -> Self {
                Self {
                    anchor: AudioAnchor::PipelineEpoch,
                    ..Self::new()
                }
            }

            async fn process(
                &mut self,
                timestamp_offset: Duration,
                samples: usize,
            ) -> AudioFrameOutcome {
                self.process_at(timestamp_offset, timestamp_offset, samples)
                    .await
            }

            // `process_audio_frame` reads the wall clock (`observed_at`) which caps
            // `capture_elapsed` at wall + AUDIO_WALL_CLOCK_TOLERANCE. Driving a multi-minute
            // simulation synchronously would otherwise pin the cap near zero, so the harness
            // injects both the capture timestamp and the observed wall clock explicitly.
            async fn process_at(
                &mut self,
                capture_offset: Duration,
                wall_offset: Duration,
                samples: usize,
            ) -> AudioFrameOutcome {
                let timestamp = Timestamp::Instant(self.timestamps.instant() + capture_offset);
                let observed_at = self.timestamps.instant() + wall_offset;
                let frame = AudioFrame::new(make_test_frame(&self.info, samples, 0.0), timestamp);
                self.process_frame_at(frame, observed_at).await
            }

            async fn process_frame_at(
                &mut self,
                frame: AudioFrame,
                observed_at: Instant,
            ) -> AudioFrameOutcome {
                process_audio_frame(
                    AudioFrameProcessContext {
                        audio_info: &self.info,
                        sample_rate: self.info.sample_rate,
                        master_clock: &self.master_clock,
                        muxer: &self.muxer,
                        health_tx: &self.health_tx,
                        shared_pause: &self.shared_pause,
                        capture_time_pause: self.capture_time_pause,
                        video_start_gate: None,
                        start_gate: &self.start_gate,
                        allow_audio_degradation: true,
                        origin: FrameProcessOrigin::Live,
                        observed_at,
                        timestamps: self.timestamps,
                        anchor: self.anchor,
                    },
                    AudioFrameProcessState {
                        timestamp_generator: &mut self.timestamp_generator,
                        gap_tracker: &mut self.gap_tracker,
                        gate_applied: &mut self.gate_applied,
                        held_before_start: &mut self.held_before_start,
                        start_admitted: &mut self.start_admitted,
                        first_tx: &mut self.first_tx,
                        frame_count: &mut self.frame_count,
                        dropped_during_pause: &mut self.dropped_during_pause,
                    },
                    frame,
                )
                .await
                .unwrap()
            }

            fn mixed() -> Self {
                let mut harness = Self::new();
                harness.info = AudioMixer::INFO;
                harness.capture_time_pause = true;
                harness.muxer = Arc::new(Mutex::new(RecordingAudioMuxer {
                    sent: harness.sent.clone(),
                    pcm: Some(harness.pcm.clone()),
                }));
                harness
            }

            fn pause_at(&self, millis: u64, paused: bool) {
                self.shared_pause.set_paused_at(
                    paused,
                    self.timestamps.instant() + Duration::from_millis(millis),
                );
            }

            fn peaks(&self, channel: usize) -> Vec<usize> {
                self.pcm
                    .lock()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, sample)| (sample[channel].abs() > 0.01).then_some(index))
                    .collect()
            }

            fn committed_audio(&mut self) -> Duration {
                self.timestamp_generator.next_timestamp(0)
            }

            fn total_silence(&self) -> Duration {
                self.gap_tracker.total_silence_inserted
            }

            fn overlap_dropped_frames(&self) -> u64 {
                self.gap_tracker.overlap_dropped_frames
            }

            fn sent(&self) -> Vec<SentAudioFrame> {
                self.sent.lock().unwrap().clone()
            }
        }

        fn mixed_pause_frame(
            timestamps: Timestamps,
            start_ms: u64,
            samples: usize,
            peaks: &[(usize, usize)],
        ) -> AudioFrame {
            let mut bytes = vec![0; samples * 8];
            for &(sample, channel) in peaks {
                let offset = sample * 8 + channel * 4;
                bytes[offset..offset + 4].copy_from_slice(&0.5_f32.to_le_bytes());
            }
            AudioFrame::new(
                AudioMixer::INFO.wrap_frame(&bytes),
                Timestamp::Instant(timestamps.instant() + Duration::from_millis(start_ms)),
            )
        }

        #[tokio::test]
        async fn mixed_pause_splits_capture_boundaries_independent_of_delivery() {
            for late_delivery in [false, true] {
                let mut harness = AudioTimelineHarness::mixed();
                let first = mixed_pause_frame(harness.timestamps, 0, 4_800, &[(960, 0), (960, 1)]);
                if !late_delivery {
                    harness
                        .process_frame_at(
                            first,
                            harness.timestamps.instant() + Duration::from_millis(100),
                        )
                        .await;
                }
                harness.pause_at(100, true);
                harness.pause_at(300, false);
                if late_delivery {
                    let first =
                        mixed_pause_frame(harness.timestamps, 0, 4_800, &[(960, 0), (960, 1)]);
                    harness
                        .process_frame_at(
                            first,
                            harness.timestamps.instant() + Duration::from_millis(600),
                        )
                        .await;
                }
                let crossing = mixed_pause_frame(
                    harness.timestamps,
                    100,
                    19_200,
                    &[(4_800, 0), (4_800, 1), (10_560, 0), (10_560, 1)],
                );
                harness
                    .process_frame_at(
                        crossing,
                        harness.timestamps.instant() + Duration::from_millis(600),
                    )
                    .await;
                assert_eq!(harness.peaks(0), [960, 5_760]);
                assert_eq!(harness.peaks(1), [960, 5_760]);
                assert_eq!(harness.timestamp_generator.total_samples, 14_400);
                assert_eq!(harness.overlap_dropped_frames(), 0);
                assert_eq!(harness.total_silence(), Duration::ZERO);
            }
        }

        #[tokio::test]
        async fn mixed_pause_live_inputs_match_backlogged_delivery() {
            for late_delivery in [false, true] {
                let mut harness = AudioTimelineHarness::mixed();
                let mut builder = AudioMixer::builder()
                    .with_timestamps(harness.timestamps)
                    .with_master_clock(harness.master_clock.clone());
                let (output, mut received) = mpsc::channel(64);
                let mut inputs = Vec::new();
                for _ in 0..2 {
                    let (input, receiver) = mpsc::channel(32);
                    builder.add_source(AudioMixer::INFO, receiver);
                    inputs.push(input);
                }
                let mut mixer = builder.build(output).unwrap();
                for chunk in 0..25 {
                    let millis = chunk * 20;
                    if millis == 100 {
                        harness.pause_at(100, true);
                    }
                    if millis == 300 {
                        harness.pause_at(300, false);
                    }
                    for (channel, input) in inputs.iter_mut().enumerate() {
                        let peaks = if [20, 200, 320].contains(&millis) {
                            vec![(0, channel)]
                        } else {
                            Vec::new()
                        };
                        input
                            .try_send(mixed_pause_frame(harness.timestamps, millis, 960, &peaks))
                            .unwrap();
                    }
                    if !late_delivery {
                        mixer
                            .tick_for_capture_pause(
                                harness.timestamps.instant() + Duration::from_millis(millis + 20),
                            )
                            .unwrap();
                        while let Ok(Some(frame)) = received.try_next() {
                            harness
                                .process_frame_at(
                                    frame,
                                    harness.timestamps.instant()
                                        + Duration::from_millis(millis + 20),
                                )
                                .await;
                        }
                    }
                }
                drop(inputs);
                mixer.finish_for_capture_pause().unwrap();
                while let Ok(Some(frame)) = received.try_next() {
                    harness
                        .process_frame_at(
                            frame,
                            harness.timestamps.instant() + Duration::from_millis(800),
                        )
                        .await;
                }
                assert_eq!(harness.peaks(0), [960, 5_760]);
                assert_eq!(harness.peaks(1), [960, 5_760]);
                assert_eq!(harness.timestamp_generator.total_samples, 14_400);
                assert_eq!(harness.overlap_dropped_frames(), 0);
                assert_eq!(harness.total_silence(), Duration::ZERO);
            }
        }

        #[tokio::test]
        async fn mixed_pause_keeps_watermark_held_capture_with_absent_input() {
            for stop_while_paused in [false, true] {
                let mut harness = AudioTimelineHarness::mixed();
                let mut builder = AudioMixer::builder()
                    .with_timestamps(harness.timestamps)
                    .with_master_clock(harness.master_clock.clone());
                let (system, system_rx) = mpsc::channel(8);
                let (mut mic, mic_rx) = mpsc::channel(8);
                builder.add_source(AudioMixer::INFO, system_rx);
                builder.add_source(AudioMixer::INFO, mic_rx);
                let (output, mut received) = mpsc::channel(32);
                let mut mixer = builder.build(output).unwrap();
                mic.try_send(mixed_pause_frame(harness.timestamps, 0, 4_800, &[(960, 1)]))
                    .unwrap();
                mixer
                    .tick_for_capture_pause(
                        harness.timestamps.instant() + Duration::from_millis(100),
                    )
                    .unwrap();
                assert!(received.try_next().is_err());
                harness.pause_at(100, true);
                if stop_while_paused {
                    drop(system);
                    drop(mic);
                    mixer.finish_for_capture_pause().unwrap();
                } else {
                    mixer
                        .tick_for_capture_pause(
                            harness.timestamps.instant() + Duration::from_millis(1_000),
                        )
                        .unwrap();
                }
                while let Ok(Some(frame)) = received.try_next() {
                    harness
                        .process_frame_at(
                            frame,
                            harness.timestamps.instant() + Duration::from_millis(1_000),
                        )
                        .await;
                }
                assert_eq!(harness.peaks(1), [960]);
                if stop_while_paused {
                    assert_eq!(harness.timestamp_generator.total_samples, 4_800);
                }
                assert_eq!(harness.dropped_during_pause, 0);
            }
        }

        #[tokio::test]
        async fn mixed_pause_drops_held_paused_capture_and_keeps_resumed_samples() {
            let mut harness = AudioTimelineHarness::mixed();
            harness.pause_at(100, true);
            harness.pause_at(300, false);
            let frame = mixed_pause_frame(
                harness.timestamps,
                0,
                24_000,
                &[(960, 0), (9_600, 0), (19_200, 0)],
            );
            harness
                .process_frame_at(
                    frame,
                    harness.timestamps.instant() + Duration::from_millis(800),
                )
                .await;
            assert_eq!(harness.peaks(0), [960, 9_600]);
            assert_eq!(harness.timestamp_generator.total_samples, 14_400);
            assert_eq!(harness.total_silence(), Duration::ZERO);
            assert_eq!(harness.overlap_dropped_frames(), 0);
        }

        #[tokio::test]
        async fn mixed_pause_before_first_sample_and_repeated_cycles_keep_the_timeline() {
            let mut harness = AudioTimelineHarness::mixed();
            harness.pause_at(20, true);
            harness.pause_at(100, false);
            harness.pause_at(200, true);
            harness.pause_at(300, false);
            harness.pause_at(350, true);
            harness.pause_at(400, false);
            let frame = mixed_pause_frame(
                harness.timestamps,
                100,
                19_200,
                &[(0, 0), (4_800, 0), (9_600, 0), (12_000, 0), (14_400, 0)],
            );
            harness
                .process_frame_at(
                    frame,
                    harness.timestamps.instant() + Duration::from_millis(800),
                )
                .await;
            let first = harness
                .shared_pause
                .unpaused_offset(harness.timestamps, Duration::from_millis(100));
            let stopped = harness
                .shared_pause
                .unpaused_offset(harness.timestamps, Duration::from_millis(500));
            assert_eq!(first, Duration::from_millis(20));
            assert_eq!(stopped.saturating_sub(first), Duration::from_millis(250));
            assert_eq!(harness.peaks(0), [0, 4_800, 7_200]);
            assert_eq!(harness.timestamp_generator.total_samples, 12_000);
            assert_eq!(harness.total_silence(), Duration::ZERO);
            assert_eq!(harness.overlap_dropped_frames(), 0);
        }

        #[tokio::test]
        async fn single_source_stop_while_paused_excludes_unfinished_pause_from_tail() {
            for cycles in [1, 8] {
                let temp = tempfile::tempdir().unwrap();
                let timestamps = Timestamps::now();
                let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
                let pipeline = OutputPipeline::builder(temp.path().join("paused-audio.ogg"))
                    .with_timestamps(timestamps)
                    .with_audio_anchor(AudioAnchor::PipelineEpoch)
                    .with_audio_source::<StopFrameSource>(None)
                    .build::<RecordingAudioMuxer>(sent.clone())
                    .await
                    .unwrap();
                let mut active_start = timestamps.instant();
                let mut active_duration = Duration::ZERO;
                for cycle in 0..cycles {
                    tokio::time::sleep(Duration::from_millis(80 / cycles)).await;
                    let paused_at = Instant::now();
                    pipeline.shared_pause.set_paused_at(true, paused_at);
                    active_duration += paused_at.duration_since(active_start);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    if cycle + 1 < cycles {
                        active_start = Instant::now();
                        pipeline.shared_pause.set_paused_at(false, active_start);
                    }
                }
                pipeline.stop().await.unwrap();
                let samples = sent
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|frame| frame.samples)
                    .sum::<usize>();
                let encoded_duration =
                    Duration::from_secs_f64(samples as f64 / f64::from(TEST_SAMPLE_RATE));
                assert!(
                    encoded_duration.abs_diff(active_duration) < Duration::from_millis(2),
                    "{cycles} cycles: encoded {encoded_duration:?}, active {active_duration:?}"
                );
            }
        }

        /// What a late Stop writes to disk ends at the stop request, so a
        /// recovery of the files reads nothing captured after it either.
        #[cfg(windows)]
        #[tokio::test]
        async fn late_stop_cut_ends_the_audio_written_to_disk_at_the_stop_request() {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("cut.ogg");
            let timestamps = Timestamps::now();
            let info = test_audio_info();
            let cut = StopCut::default();
            let (mut sender, receiver) = mpsc::channel(128);
            let pipeline = cut
                .clone()
                .scope(
                    OutputPipeline::builder(path.clone())
                        .with_timestamps(timestamps)
                        .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                            info, receiver,
                        ))
                        .build::<crate::ffmpeg::OggMuxer>(Default::default()),
                )
                .await
                .unwrap();
            let buffer = Duration::from_millis(10);
            let samples = (f64::from(info.sample_rate) * buffer.as_secs_f64()) as usize;
            let frame_at = |at: Duration| {
                AudioFrame::new(
                    make_test_frame(&info, samples, 0.25),
                    Timestamp::Instant(timestamps.instant() + at),
                )
            };
            for index in 0..20u32 {
                sender.send(frame_at(buffer * index)).await.unwrap();
            }
            tokio::time::sleep_until((timestamps.instant() + Duration::from_millis(200)).into())
                .await;
            assert!(cut.mark());
            let request = cut.instant().unwrap().duration_since(timestamps.instant());
            // Capture carries on for 500 ms before Stop reaches the pipeline.
            for index in 20..(20 + 50 + request.as_millis() as u32 / 10) {
                sender.send(frame_at(buffer * index)).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
            pipeline.stop().await.unwrap();

            let input = ffmpeg::format::input(&path).unwrap();
            let stream = input.streams().best(ffmpeg::media::Type::Audio).unwrap();
            let written = stream.duration() as f64 * f64::from(stream.time_base());
            let limit = (request + STOP_CUT_AUDIO_TOLERANCE).as_secs_f64();
            assert!(
                written <= limit + 0.03,
                "written {written:.3}s, stop request {:.3}s",
                request.as_secs_f64()
            );
            assert!(
                written >= request.as_secs_f64() - 0.03,
                "written {written:.3}s"
            );
        }

        #[tokio::test]
        async fn single_source_paused_stop_writes_only_active_time_to_ogg() {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("paused.ogg");
            let timestamps = Timestamps::now();
            let info = test_audio_info();
            let (mut sender, receiver) = mpsc::channel(4);
            let pipeline = OutputPipeline::builder(path.clone())
                .with_timestamps(timestamps)
                .with_audio_source::<ChannelAudioSource>(ChannelAudioSourceConfig::new(
                    info, receiver,
                ))
                .build::<crate::ffmpeg::OggMuxer>(Default::default())
                .await
                .unwrap();
            let mut first = pipeline.first_timestamp_watch();
            sender
                .send(AudioFrame::new(
                    make_test_frame(&info, 480, 0.25),
                    Timestamp::Instant(timestamps.instant()),
                ))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), first.wait_for(Option::is_some))
                .await
                .unwrap()
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let paused_at = Instant::now();
            pipeline.shared_pause.set_paused_at(true, paused_at);
            let active_seconds = paused_at.duration_since(timestamps.instant()).as_secs_f64();
            tokio::time::sleep(Duration::from_millis(300)).await;
            pipeline.stop().await.unwrap();
            let input = ffmpeg::format::input(&path).unwrap();
            let stream = input.streams().best(ffmpeg::media::Type::Audio).unwrap();
            let encoded_seconds = stream.duration() as f64 * f64::from(stream.time_base());
            assert!(
                (encoded_seconds - active_seconds).abs() < 0.03,
                "encoded {encoded_seconds:.3}s, active {active_seconds:.3}s"
            );
        }

        #[tokio::test]
        async fn mixed_pipeline_stop_while_paused_drains_pre_pause_capture() {
            let temp = tempfile::tempdir().unwrap();
            let timestamps = Timestamps::now();
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pipeline = OutputPipeline::builder(temp.path().join("mixed-paused-stop.ogg"))
                .with_timestamps(timestamps)
                .with_audio_source::<StopFrameSource>(None)
                .with_audio_source::<StopFrameSource>(Some(mixed_pause_frame(
                    timestamps,
                    0,
                    4_800,
                    &[(960, 1)],
                )))
                .build::<RecordingAudioMuxer>(sent.clone())
                .await
                .unwrap();
            pipeline
                .shared_pause
                .set_paused_at(true, timestamps.instant() + Duration::from_millis(100));
            // The 100 ms frame was captured entirely before Stop.
            tokio::time::sleep_until((timestamps.instant() + Duration::from_millis(150)).into())
                .await;
            tokio::time::timeout(Duration::from_secs(3), pipeline.stop())
                .await
                .unwrap()
                .unwrap();
            let frames = sent.lock().unwrap();
            assert_eq!(
                frames.iter().map(|frame| frame.samples).sum::<usize>(),
                4_800
            );
            assert_eq!(frames[0].timestamp, Duration::ZERO);
        }

        #[tokio::test(flavor = "current_thread")]
        async fn primed_track_holds_audio_until_the_start_gate_arms() {
            let gate = RecordingStartGate::new();
            let mut harness = AudioTimelineHarness::primed(gate.clone());

            assert!(matches!(
                harness.process(Duration::ZERO, 480).await,
                AudioFrameOutcome::DropFrame
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(10), 480).await,
                AudioFrameOutcome::DropFrame
            ));
            assert!(harness.sent().is_empty());
            assert_eq!(harness.held_before_start, 2);

            gate.arm_at(harness.timestamps + Duration::from_millis(25));

            assert!(matches!(
                harness.process(Duration::from_millis(20), 480).await,
                AudioFrameOutcome::Sent
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(30), 480).await,
                AudioFrameOutcome::Sent
            ));

            assert_eq!(
                harness.sent(),
                vec![
                    SentAudioFrame {
                        samples: 240,
                        timestamp: Duration::ZERO,
                    },
                    SentAudioFrame {
                        samples: 480,
                        timestamp: Duration::from_millis(5),
                    },
                ]
            );
            assert_eq!(harness.committed_audio(), Duration::from_millis(15));
        }

        fn instant_origin(remapped_ms: u64, converted_ms: u64) -> Arc<InstantScreenOrigin> {
            let origin = Arc::new(InstantScreenOrigin::default());
            origin
                .remapped
                .set(Duration::from_millis(remapped_ms))
                .unwrap();
            origin.converted(Duration::from_millis(converted_ms));
            origin
        }

        #[cfg(target_os = "macos")]
        #[tokio::test]
        async fn instant_mic_anchors_mach_time_to_the_first_encoded_screen_frame() {
            let start = Timestamps::now();
            let at = |ms| {
                Timestamp::MachAbsoluteTime(start.mach_absolute_time() + Duration::from_millis(ms))
            };
            let observed = start.instant() + Duration::from_millis(1050);
            InstantScreenOrigin::scope(false, async {
                let origin = InstantScreenOrigin::current().unwrap();
                origin.remapped.set(Duration::from_millis(35)).unwrap();
                let epoch = |frame| origin.audio_epoch(start, frame, Duration::ZERO, observed);
                assert!(epoch(at(1000)).is_none());
                origin.converted(Duration::from_millis(33));
                origin.converted(Duration::from_millis(66));
                let first = epoch(at(1000)).unwrap();
                assert_eq!(first.instant(), start.instant() + Duration::from_millis(68));
                assert!(
                    at(1000)
                        .duration_since(first)
                        .abs_diff(Duration::from_millis(932))
                        < Duration::from_micros(1)
                );
                assert!(epoch(at(60)).is_none());
                assert!(epoch(at(1200)).is_none());
            })
            .await;
            InstantScreenOrigin::scope(true, async {
                assert!(InstantScreenOrigin::current().is_none());
            })
            .await;
        }

        #[tokio::test]
        async fn instant_mic_uses_the_actual_video_origin_once_and_reports_later_gaps() {
            let (health_tx, mut events) = new_health_channel();
            let mut h = AudioTimelineHarness {
                health_tx,
                ..AudioTimelineHarness::new()
            };
            let origin = instant_origin(2501, 100);
            origin.converted(Duration::from_millis(133));
            h.gap_tracker.instant_origin = Some(origin);
            h.process(Duration::from_millis(3663), 480).await;
            assert_eq!(
                h.sent().last().unwrap().timestamp,
                Duration::from_millis(1062)
            );
            assert!(events.try_recv().is_err());
            h.process(Duration::from_millis(3913), 480).await;
            assert_eq!(h.committed_audio(), Duration::from_millis(1322));
            assert!(matches!(
                events.try_recv(),
                Ok(PipelineHealthEvent::AudioGapDetected { gap_ms: 240 })
            ));
        }

        #[tokio::test]
        async fn instant_mic_falls_back_once_for_a_missing_origin_or_very_late_packet() {
            for (converted, delay, head) in [
                (true, 2000, 2000),
                (true, 2001, 0),
                (true, 180_000, 0),
                (false, 50, 0),
            ] {
                let mut h = AudioTimelineHarness::new();
                let origin = Arc::new(InstantScreenOrigin::default());
                origin.remapped.set(Duration::ZERO).unwrap();
                if converted {
                    origin.converted(Duration::ZERO);
                }
                h.gap_tracker.instant_origin = Some(origin.clone());
                h.process(Duration::from_millis(delay), 480).await;
                origin.converted(Duration::ZERO);
                h.process(Duration::from_millis(delay + 10), 480).await;
                assert_eq!(h.committed_audio(), Duration::from_millis(head + 20));
                assert_eq!(
                    h.sent().last().unwrap().timestamp,
                    Duration::from_millis(head + 10)
                );
            }
        }

        #[tokio::test]
        async fn instant_mic_keeps_the_first_post_pause_samples() {
            let mut h = AudioTimelineHarness::mixed();
            h.gap_tracker.instant_origin = Some(instant_origin(20, 0));
            h.pause_at(35, true);
            h.pause_at(3035, false);
            let frame = mixed_pause_frame(h.timestamps, 3070, 480, &[(0, 0), (479, 1)]);
            h.process_frame_at(frame, h.timestamps.instant() + Duration::from_millis(3100))
                .await;
            assert_eq!(h.peaks(0), [2400]);
            assert_eq!(h.peaks(1), [2879]);
        }

        #[tokio::test]
        async fn instant_screen_origin_is_scoped_to_the_build() {
            assert!(InstantScreenOrigin::current().is_none());
            InstantScreenOrigin::scope(false, async {
                let origin = InstantScreenOrigin::current().unwrap();
                let publish = async {
                    tokio::task::yield_now().await;
                    origin.converted(Duration::from_millis(33));
                };
                tokio::join!(origin.wait_for_conversion(), publish);
                assert_eq!(*origin.converted.get().unwrap(), Duration::from_millis(33));
            })
            .await;
            assert!(InstantScreenOrigin::current().is_none());
        }

        #[tokio::test]
        async fn instant_mic_preserves_early_or_future_stamped_speech() {
            for (remap, converted, capture, wall) in
                [(80, 33, 90, 115), (0, 0, 200, 50), (2501, 0, 501, 2502)]
            {
                let (health_tx, mut events) = new_health_channel();
                let mut h = AudioTimelineHarness {
                    health_tx,
                    ..AudioTimelineHarness::new()
                };
                h.gap_tracker.instant_origin = Some(instant_origin(remap, converted));
                h.process_at(
                    Duration::from_millis(capture),
                    Duration::from_millis(wall),
                    480,
                )
                .await;
                assert!(events.try_recv().is_err());
                assert_eq!(
                    h.sent(),
                    [SentAudioFrame {
                        samples: 480,
                        timestamp: Duration::ZERO
                    }]
                );
            }
        }
        #[tokio::test(flavor = "current_thread")]
        async fn primed_epoch_anchored_track_anchors_at_the_arm_point() {
            let gate = RecordingStartGate::new();
            let mut harness = AudioTimelineHarness {
                start_gate: Some(gate.clone()),
                ..AudioTimelineHarness::new_epoch_anchored()
            };

            assert!(matches!(
                harness.process(Duration::from_millis(500), 480).await,
                AudioFrameOutcome::DropFrame
            ));
            gate.arm_at(harness.timestamps + Duration::from_millis(1_000));

            assert!(matches!(
                harness.process(Duration::from_millis(1_020), 480).await,
                AudioFrameOutcome::Sent
            ));

            let sent = harness.sent();
            let (frame, head) = sent.split_last().unwrap();
            let head_samples: usize = head.iter().map(|frame| frame.samples).sum();
            assert_eq!(head_samples, 960);
            assert_eq!(
                *frame,
                SentAudioFrame {
                    samples: 480,
                    timestamp: Duration::from_millis(20),
                }
            );
        }

        #[tokio::test(flavor = "current_thread")]
        async fn overlapping_delayed_mic_frame_is_trimmed() {
            let mut harness = AudioTimelineHarness::new();

            assert!(matches!(
                harness.process(Duration::ZERO, 1_680).await,
                AudioFrameOutcome::Sent
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(35), 960).await,
                AudioFrameOutcome::Sent
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(35), 1_680).await,
                AudioFrameOutcome::Sent
            ));

            assert_eq!(
                harness.sent(),
                vec![
                    SentAudioFrame {
                        samples: 1_680,
                        timestamp: Duration::ZERO,
                    },
                    SentAudioFrame {
                        samples: 960,
                        timestamp: Duration::from_millis(35),
                    },
                    SentAudioFrame {
                        samples: 720,
                        timestamp: Duration::from_millis(55),
                    },
                ]
            );
        }

        #[tokio::test(flavor = "current_thread")]
        async fn fully_overlapping_delayed_mic_frame_is_dropped() {
            let mut harness = AudioTimelineHarness::new();

            assert!(matches!(
                harness.process(Duration::ZERO, 1_680).await,
                AudioFrameOutcome::Sent
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(35), 960).await,
                AudioFrameOutcome::Sent
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(55), 960).await,
                AudioFrameOutcome::Sent
            ));
            assert!(matches!(
                harness.process(Duration::from_millis(35), 1_680).await,
                AudioFrameOutcome::DropFrame
            ));

            assert_eq!(harness.sent().len(), 3);
        }

        const CHUNK: Duration = Duration::from_millis(20);
        const CHUNK_SAMPLES: usize = 960;

        fn assert_contiguous(harness: &AudioTimelineHarness, chunks: usize) {
            let sent = harness.sent();
            assert_eq!(sent.len(), chunks, "every chunk must be muxed whole");
            for (index, frame) in sent.iter().enumerate() {
                assert_eq!(
                    *frame,
                    SentAudioFrame {
                        samples: CHUNK_SAMPLES,
                        timestamp: CHUNK * index as u32,
                    },
                    "chunk {index} must keep its samples and its place"
                );
            }
            assert_eq!(harness.gap_tracker.overlap_event_count, 0);
            assert_eq!(harness.total_silence(), Duration::ZERO);
        }

        // Contiguous, truthful 20 ms chunks: the first reaches the mux task
        // late and later chunks promptly (a slow first receive, or a mixer
        // waiting out its buffer timeout for a late source). Falling delivery
        // latency is not overlap. The schedules are the ones that delete
        // exactly 279 and 842 samples before the first marker and 250 samples
        // at 1.10 s when the bound is measured from the first delivery, the
        // losses measured in saved Windows Instant recordings.
        #[tokio::test(flavor = "current_thread")]
        async fn delivery_catch_up_keeps_every_sample() {
            for (lost_before_fix, step_at) in [(279_u64, None), (842, None), (250, Some(55_u64))] {
                let mut harness = AudioTimelineHarness::new();
                let first_lag = AUDIO_WALL_CLOCK_TOLERANCE
                    + Duration::from_nanos(lost_before_fix * 1_000_000_000 / 48_000 + 1);
                for chunk in 0_u64..300 {
                    let capture = CHUNK * chunk as u32;
                    let later_lag = if step_at.is_some_and(|step| chunk < step) {
                        Duration::from_micros(500)
                    } else {
                        Duration::ZERO
                    };
                    let observed = first_lag.max(capture + later_lag);
                    assert!(matches!(
                        harness.process_at(capture, observed, CHUNK_SAMPLES).await,
                        AudioFrameOutcome::Sent
                    ));
                }
                assert_contiguous(&harness, 300);
            }
        }

        // A 1.5 s startup backlog: the first chunk is delivered 1.5 s after
        // its capture, the queue drains in a burst, then delivery is live.
        #[tokio::test(flavor = "current_thread")]
        async fn startup_backlog_drain_keeps_every_sample() {
            let mut harness = AudioTimelineHarness::new();
            let backlog = Duration::from_millis(1_500);
            for chunk in 0_u32..200 {
                let capture = CHUNK * chunk;
                let observed = (backlog + Duration::from_micros(100) * chunk)
                    .max(capture + Duration::from_millis(2));
                assert!(matches!(
                    harness.process_at(capture, observed, CHUNK_SAMPLES).await,
                    AudioFrameOutcome::Sent
                ));
            }
            assert_contiguous(&harness, 200);
        }

        // A frame captured before the samples already committed is still
        // trimmed or dropped after a slow first receive.
        #[tokio::test(flavor = "current_thread")]
        async fn genuine_overlap_is_trimmed_and_dropped_after_slow_first_receive() {
            let mut harness = AudioTimelineHarness::new();
            let first_lag = Duration::from_millis(300);
            for chunk in 0_u32..20 {
                let capture = CHUNK * chunk;
                assert!(matches!(
                    harness
                        .process_at(capture, first_lag.max(capture), CHUNK_SAMPLES)
                        .await,
                    AudioFrameOutcome::Sent
                ));
            }
            let now = CHUNK * 20;

            // A duplicated buffer (chunk 19 delivered again) is dropped whole.
            assert!(matches!(
                harness.process_at(CHUNK * 19, now, CHUNK_SAMPLES).await,
                AudioFrameOutcome::DropFrame
            ));
            // A chunk starting 10 ms before the committed end loses exactly
            // those 10 ms.
            assert!(matches!(
                harness
                    .process_at(
                        now.saturating_sub(Duration::from_millis(10)),
                        now,
                        CHUNK_SAMPLES,
                    )
                    .await,
                AudioFrameOutcome::Sent
            ));

            let sent = harness.sent();
            assert_eq!(sent.len(), 21);
            assert_eq!(
                sent[20],
                SentAudioFrame {
                    samples: 480,
                    timestamp: now,
                }
            );
            assert_eq!(harness.overlap_dropped_frames(), 1);
            assert_eq!(harness.gap_tracker.overlap_event_count, 2);
        }

        // A source clock that jumps 100 ms backwards (a device restart
        // re-stamping the past) has its repeated stretch dropped until its
        // capture time catches up with the committed samples.
        #[tokio::test(flavor = "current_thread")]
        async fn backwards_source_clock_is_dropped_after_slow_first_receive() {
            let mut harness = AudioTimelineHarness::new();
            let first_lag = Duration::from_millis(300);
            let jump_back = Duration::from_millis(100);
            for chunk in 0_u32..40 {
                let live = CHUNK * chunk;
                let capture = if chunk < 20 {
                    live
                } else {
                    live.saturating_sub(jump_back)
                };
                let outcome = harness
                    .process_at(capture, first_lag.max(live), CHUNK_SAMPLES)
                    .await;
                if (20..25).contains(&chunk) {
                    assert!(
                        matches!(outcome, AudioFrameOutcome::DropFrame),
                        "re-stamped chunk {chunk} overlaps committed audio"
                    );
                } else {
                    assert!(matches!(outcome, AudioFrameOutcome::Sent));
                }
            }
            assert_eq!(harness.overlap_dropped_frames(), 5);
            assert_eq!(harness.sent().len(), 35);
            assert_eq!(harness.committed_audio(), CHUNK * 35);
            assert_eq!(harness.total_silence(), Duration::ZERO);
        }

        // The mixer stamps its output by sample count, so a fast device clock
        // shows up only as stamps running ahead of the delivery instant. The
        // wall-clock bound still trims that audio back: committed audio never
        // leads the delivery instant by more than the tolerance plus one
        // overlap step.
        #[tokio::test(flavor = "current_thread")]
        async fn fast_sample_stamped_clock_is_still_bounded() {
            for first_lag in [Duration::ZERO, Duration::from_millis(50)] {
                let mut harness = AudioTimelineHarness::new();
                // 20 ms of samples every 19.8 ms of real time (1% fast).
                let wall_per_chunk = Duration::from_micros(19_800);
                let chunks = 3_000_u32;
                let mut max_lead = Duration::ZERO;
                for chunk in 0..chunks {
                    let stamped = CHUNK * chunk;
                    let observed = first_lag + wall_per_chunk * chunk;
                    let committed = harness.committed_audio();
                    max_lead = max_lead.max(committed.saturating_sub(observed));
                    harness.process_at(stamped, observed, CHUNK_SAMPLES).await;
                }
                let real_time = first_lag + wall_per_chunk * chunks;
                assert!(
                    harness.gap_tracker.overlap_event_count > 0,
                    "a fast sample-stamped clock must be trimmed"
                );
                assert!(
                    max_lead <= AUDIO_WALL_CLOCK_TOLERANCE + AUDIO_OVERLAP_TOLERANCE * 2,
                    "committed audio led the delivery instant by {max_lead:?}"
                );
                assert!(
                    harness.committed_audio() <= real_time + AUDIO_WALL_CLOCK_TOLERANCE + CHUNK,
                    "fast clock must not grow without bound"
                );
            }
        }

        // A real capture gap after a slow first receive still gets silence,
        // never more than the real gap, and no captured sample is dropped.
        // The gap bound is deliberately unchanged: it is still measured from
        // the first delivery.
        #[tokio::test(flavor = "current_thread")]
        async fn real_gap_is_filled_after_slow_first_receive() {
            let mut harness = AudioTimelineHarness::new();
            let first_lag = Duration::from_millis(150);
            let gap = Duration::from_millis(300);
            for chunk in 0_u32..100 {
                let live = CHUNK * chunk;
                let capture = if chunk < 50 { live } else { live + gap };
                assert!(matches!(
                    harness
                        .process_at(capture, first_lag.max(capture), CHUNK_SAMPLES)
                        .await,
                    AudioFrameOutcome::Sent
                ));
            }
            let silence = harness.total_silence();
            assert!(
                silence >= gap.saturating_sub(first_lag.saturating_sub(AUDIO_WALL_CLOCK_TOLERANCE))
                    && silence <= gap,
                "inserted {silence:?} for a {gap:?} gap"
            );
            assert_eq!(harness.gap_tracker.overlap_event_count, 0);
            let real: usize = harness
                .sent()
                .iter()
                .filter(|frame| frame.samples == CHUNK_SAMPLES)
                .count();
            assert!(real >= 100, "every captured chunk must be muxed");
        }

        // Pause and resume after a slow first receive: the pause is excised
        // from both clocks and every captured sample is kept.
        #[tokio::test(flavor = "current_thread")]
        async fn pause_resume_after_slow_first_receive_keeps_every_sample() {
            let mut harness = AudioTimelineHarness::new();
            let first_lag = Duration::from_millis(200);
            let pause = Duration::from_secs(1);
            for chunk in 0_u32..100 {
                if chunk == 50 {
                    harness
                        .shared_pause
                        .inner
                        .lock()
                        .unwrap()
                        .total_pause_duration = pause;
                }
                let live = CHUNK * chunk;
                let capture = if chunk < 50 { live } else { live + pause };
                assert!(matches!(
                    harness
                        .process_at(capture, first_lag.max(capture), CHUNK_SAMPLES)
                        .await,
                    AudioFrameOutcome::Sent
                ));
            }
            assert_contiguous(&harness, 100);
        }

        #[test]
        fn real_capture_gap_still_requests_silence() {
            let timestamps = Timestamps::now();
            let mut tracker = AudioGapTracker::new(false, timestamps);
            let wall_clock_start = Instant::now();

            tracker.mark_started(Timestamp::Instant(timestamps.instant()), wall_clock_start);

            let gap = tracker
                .detect_gap(
                    Timestamp::Instant(timestamps.instant() + Duration::from_millis(300)),
                    Duration::from_millis(20),
                    Duration::ZERO,
                    wall_clock_start + Duration::from_millis(300),
                )
                .expect("300ms capture gap after 20ms of samples must insert silence");

            assert_eq!(gap, Duration::from_millis(280));
        }

        fn abs_skew(a: Duration, b: Duration) -> Duration {
            a.saturating_sub(b).max(b.saturating_sub(a))
        }

        // The 5m30s drift and stall run below, with a first chunk delivered
        // 250 ms late. The slow start costs no captured audio, and the slow
        // mic clock is still absorbed by bounded silence. The gap path keeps
        // measuring from the first delivery, so its correction band widens by
        // the part of the first delivery lag beyond the tolerance.
        #[tokio::test(flavor = "current_thread")]
        async fn long_drift_and_stalls_after_slow_first_receive_keep_every_sample() {
            let mut harness = AudioTimelineHarness::new();
            let audio_content = CHUNK_SAMPLES as f64 / TEST_SAMPLE_RATE as f64;
            let mic_drift = 1.001;
            let first_lag = Duration::from_millis(250);
            let stalls: [(u64, u64); 8] = [
                (1_000, 120),
                (3_000, 40),
                (5_000, 80),
                (7_000, 293),
                (9_000, 114),
                (11_000, 43),
                (13_000, 160),
                (15_000, 200),
            ];

            let mut backlog_lag = Duration::ZERO;
            let mut max_skew = Duration::ZERO;
            for k in 0..16_500u64 {
                if let Some((_, stall_ms)) = stalls.iter().find(|(idx, _)| *idx == k) {
                    backlog_lag = Duration::from_millis(*stall_ms);
                }
                let capture = Duration::from_secs_f64(k as f64 * audio_content * mic_drift);
                let wall = first_lag.max(capture + backlog_lag);
                backlog_lag = backlog_lag.saturating_sub(Duration::from_secs_f64(audio_content));

                assert!(matches!(
                    harness.process_at(capture, wall, CHUNK_SAMPLES).await,
                    AudioFrameOutcome::Sent
                ));
                let committed = harness.committed_audio();
                max_skew = max_skew.max(abs_skew(committed, capture));
            }

            let band =
                Duration::from_millis(100) + first_lag.saturating_sub(AUDIO_WALL_CLOCK_TOLERANCE);
            assert!(
                max_skew < band,
                "audio drifted from the capture clock by {max_skew:?}"
            );
            assert_eq!(harness.gap_tracker.overlap_event_count, 0);
            assert!(harness.total_silence() < Duration::from_secs(1));
            for pair in harness.sent().windows(2) {
                assert!(pair[1].timestamp >= pair[0].timestamp);
            }
        }

        // With the mic source no longer fabricating silence for transient stalls, a stall
        // where the device keeps capturing and later delivers its backlog in order (with the
        // true, continuous capture timestamps) must reconcile cleanly: the committed audio
        // timeline tracks the capture span, no silence is inserted, and no real frame is
        // dropped. This is the post-fix shape of the original 399ms-overrun repro.
        #[tokio::test(flavor = "current_thread")]
        async fn transient_stall_in_order_backlog_no_overrun_no_drop() {
            let mut harness = AudioTimelineHarness::new();
            let frame = Duration::from_millis(20);
            let samples = 960usize;

            for k in 0..5u64 {
                let t = frame * k as u32;
                assert!(matches!(
                    harness.process_at(t, t, samples).await,
                    AudioFrameOutcome::Sent
                ));
            }

            // Frames 5..=10 were captured during a ~120ms delivery stall and arrive together
            // at the resume wall clock, but keep their true continuous capture timestamps.
            let resume_wall = frame * 11;
            for k in 5..=10u64 {
                let capture = frame * k as u32;
                assert!(
                    matches!(
                        harness.process_at(capture, resume_wall, samples).await,
                        AudioFrameOutcome::Sent
                    ),
                    "backlog frame {k} must be kept, not dropped"
                );
            }

            for k in 11..16u64 {
                let t = frame * k as u32;
                assert!(matches!(
                    harness.process_at(t, t, samples).await,
                    AudioFrameOutcome::Sent
                ));
            }

            let committed = harness.committed_audio();
            let capture_span = frame * 16;
            assert!(
                abs_skew(committed, capture_span) <= Duration::from_millis(5),
                "committed audio {committed:?} drifted from capture span {capture_span:?}"
            );
            assert_eq!(
                harness.total_silence(),
                Duration::ZERO,
                "late-but-present audio must not trigger silence insertion"
            );
            assert_eq!(
                harness.overlap_dropped_frames(),
                0,
                "no real audio frame may be discarded for late-but-present delivery"
            );
        }

        // System audio (WASAPI loopback) may deliver its first packet long after
        // the recording starts — the first packet marks "first sound played",
        // not "source ready". An epoch-anchored track reports the pipeline
        // epoch as its start and synthesizes head silence, so a late first
        // sound can never become the cross-track alignment anchor and cut the
        // head off the display/mic tracks.
        #[tokio::test(flavor = "current_thread")]
        async fn epoch_anchor_fills_head_and_reports_epoch_start() {
            let mut harness = AudioTimelineHarness::new_epoch_anchored();
            let (tx, mut rx) = oneshot::channel();
            harness.first_tx = Some(tx);

            let first_frame_at = Duration::from_millis(2_500);
            assert!(matches!(
                harness
                    .process_at(first_frame_at, first_frame_at, 960)
                    .await,
                AudioFrameOutcome::Sent
            ));

            let start = rx
                .try_recv()
                .unwrap()
                .expect("first timestamp must be reported");
            assert!(
                start.signed_duration_since_secs(harness.timestamps).abs() < 1e-9,
                "track start must be the pipeline epoch, not the first frame"
            );

            let committed = harness.committed_audio();
            let expected =
                first_frame_at + Duration::from_secs_f64(960.0 / TEST_SAMPLE_RATE as f64);
            assert!(
                abs_skew(committed, expected) <= Duration::from_millis(1),
                "timeline must cover head silence + frame, got {committed:?}"
            );

            let sent = harness.sent();
            let head_samples: usize = sent[..sent.len() - 1].iter().map(|f| f.samples).sum();
            assert_eq!(
                head_samples,
                (TEST_SAMPLE_RATE as f64 * 2.5) as usize,
                "head silence must cover exactly epoch..first frame"
            );
            assert!(
                sent[..sent.len() - 1]
                    .iter()
                    .all(|f| f.samples <= TEST_SAMPLE_RATE as usize),
                "head silence must be chunked to at most 1s frames"
            );
            let real = sent.last().unwrap().clone();
            assert_eq!(real.samples, 960);
            assert!(
                abs_skew(real.timestamp, first_frame_at) <= Duration::from_millis(1),
                "first real frame must land at its capture offset from the epoch"
            );
            for pair in sent.windows(2) {
                assert!(pair[1].timestamp >= pair[0].timestamp);
            }
            assert_eq!(
                harness.total_silence(),
                Duration::ZERO,
                "head anchoring must not count as gap-repair silence"
            );
        }

        // While the system plays nothing, loopback delivers nothing; when
        // sound resumes after a long dead zone the resumed content must land
        // at its capture time in one detection, not smeared early by a
        // truncated insertion.
        #[tokio::test(flavor = "current_thread")]
        async fn epoch_anchor_dead_zone_resumes_at_capture_time() {
            let mut harness = AudioTimelineHarness::new_epoch_anchored();

            let frame_dur = Duration::from_secs_f64(960.0 / TEST_SAMPLE_RATE as f64);
            assert!(matches!(
                harness
                    .process_at(Duration::from_millis(50), Duration::from_millis(50), 960)
                    .await,
                AudioFrameOutcome::Sent
            ));

            let resume_at = Duration::from_secs(30);
            assert!(matches!(
                harness.process_at(resume_at, resume_at, 960).await,
                AudioFrameOutcome::Sent
            ));

            let committed = harness.committed_audio();
            assert!(
                abs_skew(committed, resume_at + frame_dur) <= Duration::from_millis(5),
                "post-dead-zone audio must land at capture time, got {committed:?}"
            );

            let sent = harness.sent();
            let last = sent.last().unwrap();
            assert_eq!(last.samples, 960);
            assert!(
                abs_skew(last.timestamp, resume_at) <= Duration::from_millis(5),
                "resumed frame must be muxed at its capture offset, got {:?}",
                last.timestamp
            );
            assert!(
                sent.iter().all(|f| f.samples <= TEST_SAMPLE_RATE as usize),
                "gap silence must be chunked to at most 1s frames"
            );
            for pair in sent.windows(2) {
                assert!(pair[1].timestamp >= pair[0].timestamp);
            }
        }

        // Device-backed tracks (microphone) keep the first-frame anchor: the
        // track starts when the device produces its first samples.
        #[tokio::test(flavor = "current_thread")]
        async fn first_frame_anchor_reports_first_frame_start() {
            let mut harness = AudioTimelineHarness::new();
            let (tx, mut rx) = oneshot::channel();
            harness.first_tx = Some(tx);

            let first_frame_at = Duration::from_millis(2_500);
            assert!(matches!(
                harness
                    .process_at(first_frame_at, first_frame_at, 960)
                    .await,
                AudioFrameOutcome::Sent
            ));

            let start = rx
                .try_recv()
                .unwrap()
                .expect("first timestamp must be reported");
            assert!(
                (start.signed_duration_since_secs(harness.timestamps) - 2.5).abs() < 1e-6,
                "mic-style tracks must still report the first frame as start"
            );

            let sent = harness.sent();
            assert_eq!(sent.len(), 1, "no head silence for first-frame anchoring");
            assert_eq!(sent[0].samples, 960);
            assert_eq!(sent[0].timestamp, Duration::ZERO);
        }

        // 5m30s simulated recording at 48kHz with a 0.1% slow mic clock and eight stalls
        // (5-293ms) that later fill. The sample-count audio timeline must keep tracking the
        // device capture clock within a bounded window (gap-corrected, never runaway), and
        // a slow-clock drift must be absorbed by bounded silence rather than by discarding
        // captured audio.
        #[tokio::test(flavor = "current_thread")]
        async fn five_minute_recording_audio_stays_bounded_under_drift_and_stalls() {
            let mut harness = AudioTimelineHarness::new();
            let rate = TEST_SAMPLE_RATE as f64;
            let samples = 960usize;
            let audio_content = samples as f64 / rate; // 20ms of audio per frame
            let mic_drift = 1.001; // 960 samples take 0.1% longer than 20ms of system time
            let total_frames = 16_500u64; // ~330s

            let stalls: [(u64, u64); 8] = [
                (1_000, 120),
                (3_000, 40),
                (5_000, 80),
                (7_000, 293),
                (9_000, 114),
                (11_000, 43),
                (13_000, 160),
                (15_000, 200),
            ];

            let mut backlog_lag = Duration::ZERO;
            let mut max_skew = Duration::ZERO;

            for k in 0..total_frames {
                if let Some((_, stall_ms)) = stalls.iter().find(|(idx, _)| *idx == k) {
                    backlog_lag = Duration::from_millis(*stall_ms);
                }

                let capture = Duration::from_secs_f64(k as f64 * audio_content * mic_drift);
                let wall = capture + backlog_lag;
                backlog_lag = backlog_lag.saturating_sub(Duration::from_secs_f64(audio_content));

                assert!(
                    matches!(
                        harness.process_at(capture, wall, samples).await,
                        AudioFrameOutcome::Sent
                    ),
                    "frame {k} unexpectedly not sent"
                );

                let committed = harness.committed_audio();
                max_skew = max_skew.max(abs_skew(committed, capture));
            }

            assert!(
                max_skew < Duration::from_millis(100),
                "audio drifted from the capture clock by {max_skew:?} over the recording"
            );
            assert_eq!(
                harness.overlap_dropped_frames(),
                0,
                "slow-clock drift must be corrected with silence, never by dropping real audio"
            );
            let silence = harness.total_silence();
            assert!(
                silence < Duration::from_secs(1),
                "drift correction silence {silence:?} is not bounded"
            );

            for pair in harness.sent().windows(2) {
                assert!(
                    pair[1].timestamp >= pair[0].timestamp,
                    "muxed audio timestamps must be monotonic"
                );
            }
        }

        // The video leg is wall-clock pinned via VideoDriftTracker. Over a long recording a
        // camera whose real rate differs from nominal (here ~26.44fps with 0.1% drift) must
        // stay within a bounded window of the wall clock, so it cannot accumulate unbounded
        // skew against the capture-clock-tracked audio leg.
        #[test]
        fn video_timeline_stays_bounded_to_wall_clock_over_long_recording() {
            let mut video = VideoDriftTracker::new();
            let fps = 26.44f64;
            let interval = 1.0 / fps;
            let total_frames = (330.0 * fps) as u64;

            let mut max_skew = Duration::ZERO;
            let mut last = Duration::ZERO;
            for v in 0..total_frames {
                let wall = Duration::from_secs_f64(v as f64 * interval * 1.001);
                let camera_dur = Duration::from_secs_f64(v as f64 * interval);
                let out = video.calculate_timestamp(camera_dur, wall);
                assert!(out >= last, "video timeline must be monotonic");
                last = out;
                max_skew = max_skew.max(abs_skew(out, wall));
            }

            assert!(
                max_skew < Duration::from_millis(250),
                "video drifted from the wall clock by {max_skew:?} (correction failed)"
            );
        }

        // A static screen (or a capture-stream restart) stops frame delivery
        // entirely. The gap must survive into the output timeline: collapsing
        // it compresses video relative to audio and desyncs the recording.
        #[test]
        fn video_timeline_preserves_capture_gaps() {
            let mut video = VideoDriftTracker::new();
            let interval = 1.0 / 30.0;

            let mut outs = Vec::new();
            for v in 0..150u64 {
                let t = Duration::from_secs_f64(v as f64 * interval);
                outs.push(video.calculate_timestamp(t, t));
            }
            // 4s with no frames delivered, then delivery resumes with
            // timestamps that include the gap.
            for v in 150..300u64 {
                let t = Duration::from_secs_f64(v as f64 * interval + 4.0);
                outs.push(video.calculate_timestamp(t, t));
            }

            let gap = outs[150].saturating_sub(outs[149]);
            assert!(
                gap >= Duration::from_secs_f64(3.5),
                "capture gap collapsed to {gap:?} in the output timeline"
            );

            let span = outs[299].saturating_sub(outs[0]);
            let real = 299.0 * interval + 4.0;
            assert!(
                (span.as_secs_f64() - real).abs() < 0.3,
                "output span {span:?} does not match real elapsed time {real:.2}s"
            );
        }

        #[test]
        fn video_timestamp_span_reports_first_and_last_sent() {
            let span = VideoTimestampSpan::default();
            assert!(span.get().is_none(), "unset span must be None");

            span.record(Duration::from_millis(100));
            span.record(Duration::from_millis(133));
            span.record(Duration::from_millis(4000)); // across a capture gap

            let (first, last) = span.get().expect("span should be set");
            assert_eq!(first, Duration::from_millis(100));
            assert_eq!(last, Duration::from_millis(4000));
        }

        #[cfg(windows)]
        #[test]
        fn screen_stop_is_the_last_frame_the_source_delivered() {
            let span = VideoTimestampSpan::default();
            span.mark_capture_end();
            assert_eq!(span.capture_end(), None);

            span.record(Duration::from_millis(500));
            assert_eq!(span.capture_end(), None);
            span.record(Duration::from_millis(10_500));
            span.mark_capture_end();
            span.record(Duration::from_millis(44_500));

            assert_eq!(span.capture_end(), Some(Duration::from_secs(10)));
        }

        #[cfg(windows)]
        #[test]
        fn screen_stop_report_made_after_the_stop_reply_is_read_later() {
            use std::sync::atomic::Ordering;

            let exit = std::sync::Arc::new(crate::output_pipeline::core::CaptureExit::default());
            let at_stop = crate::output_pipeline::core::ScreenCaptureAtStop(exit.clone());
            let late = at_stop.clone();

            at_stop.report(true);
            assert!(!exit.screen_not_delivering.load(Ordering::Acquire));

            std::thread::spawn(move || late.report(false))
                .join()
                .unwrap();
            assert!(exit.screen_not_delivering.load(Ordering::Acquire));
        }

        #[test]
        fn static_video_tail_covers_the_final_capture_gap() {
            assert_eq!(
                static_video_tail_timestamp(
                    Duration::from_millis(80),
                    Duration::from_secs(3),
                    Duration::from_millis(16),
                ),
                Some(Duration::from_millis(2984))
            );
        }

        #[test]
        fn active_video_does_not_gain_a_redundant_tail_frame() {
            assert_eq!(
                static_video_tail_timestamp(
                    Duration::from_millis(2980),
                    Duration::from_secs(3),
                    Duration::from_millis(16),
                ),
                None
            );
        }

        #[test]
        fn video_tail_never_precedes_the_last_frame() {
            assert_eq!(
                static_video_tail_timestamp(
                    Duration::from_millis(100),
                    Duration::from_millis(10),
                    Duration::from_millis(16),
                ),
                None
            );
        }
        #[cfg(target_os = "linux")]
        mod configured_audio_tail {
            use super::*;

            #[derive(Clone, Debug)]
            struct ObservedFrame {
                samples: usize,
                timestamp: Duration,
                pcm: Vec<f32>,
            }

            #[derive(Clone, Default)]
            struct Observation {
                frames: Arc<std::sync::Mutex<Vec<ObservedFrame>>>,
                events: Arc<std::sync::Mutex<Vec<&'static str>>>,
                first_frame: Arc<tokio::sync::Notify>,
            }

            struct ObservedMuxer(Observation);

            impl Muxer for ObservedMuxer {
                type Config = Observation;

                async fn setup(
                    config: Self::Config,
                    _output_path: PathBuf,
                    _video_config: Option<VideoInfo>,
                    _audio_config: Option<AudioInfo>,
                    _pause_flag: Arc<AtomicBool>,
                    _tasks: &mut TaskPool,
                ) -> anyhow::Result<Self> {
                    Ok(Self(config))
                }

                fn stop(&mut self) {
                    self.0.events.lock().unwrap().push("mux-stop");
                }

                fn finish(&mut self, _timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
                    Ok(Ok(()))
                }
            }

            impl AudioMuxer for ObservedMuxer {
                fn send_audio_frame(
                    &mut self,
                    frame: AudioFrame,
                    timestamp: Duration,
                ) -> anyhow::Result<()> {
                    let count = frame.inner.samples() * TEST_CHANNELS;
                    let pcm = frame.inner.data(0)[..count * size_of::<f32>()]
                        .chunks_exact(size_of::<f32>())
                        .map(|bytes| f32::from_ne_bytes(bytes.try_into().unwrap()))
                        .collect::<Vec<_>>();
                    let silent = pcm.iter().all(|sample| *sample == 0.0);
                    self.0.events.lock().unwrap().push(if silent {
                        "silence"
                    } else {
                        "real-audio"
                    });
                    self.0.frames.lock().unwrap().push(ObservedFrame {
                        samples: frame.inner.samples(),
                        timestamp,
                        pcm,
                    });
                    self.0.first_frame.notify_one();
                    Ok(())
                }
            }

            struct StopReportingSource {
                info: AudioInfo,
                observation: Observation,
                failure_scope: Option<PipelineBuildScope>,
                return_stop_error: bool,
            }

            impl AudioSource for StopReportingSource {
                type Config = Self;

                fn setup(
                    config: Self::Config,
                    _tx: mpsc::Sender<AudioFrame>,
                    _ctx: &mut SetupCtx,
                ) -> impl Future<Output = anyhow::Result<Self>> + Send + 'static {
                    future::ready(Ok(config))
                }

                fn audio_info(&self) -> AudioInfo {
                    self.info
                }

                async fn stop(&mut self) -> anyhow::Result<()> {
                    self.observation.events.lock().unwrap().push("source-stop");
                    if let Some(scope) = &self.failure_scope {
                        self.observation.events.lock().unwrap().push("source-error");
                        scope.fail_required(
                            "Backend failure first observed during source Stop".into(),
                        );
                    }
                    if self.return_stop_error {
                        self.observation.events.lock().unwrap().push("source-error");
                        return Err(anyhow!("Cleanup failed during source Stop"));
                    }
                    Ok(())
                }
            }

            #[derive(Clone, Copy)]
            enum StopCause {
                Healthy,
                LegacyHealthy,
                CurrentSource,
                SiblingSource,
                FirstReportedAtSourceStop,
                MissingCleanupScopeStopError,
            }

            async fn reach_tail_target(timestamps: Timestamps) {
                let target = timestamps.instant() + Duration::from_millis(100);
                while Instant::now() < target {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(target)).await;
                }
            }

            async fn configure_case(
                cause: StopCause,
                queued_before_cancel: bool,
            ) -> (Observation, PipelineJoinReport) {
                let parent = if matches!(cause, StopCause::LegacyHealthy) {
                    PipelineBuildScope::new()
                } else {
                    PipelineBuildScope::new_studio_lifetime()
                };
                let scope = parent.child_transaction();
                let sibling = parent.child_transaction();
                let stop = CancellationToken::new();
                scope.register_token(stop.clone());
                assert!(scope.commit());
                assert!(sibling.commit());
                let info = test_audio_info();
                let timestamps = Timestamps::now();
                let clock = MasterClock::new(timestamps, TEST_SAMPLE_RATE);
                let (health_tx, _health_rx) = new_health_channel();
                let mut context = SetupCtx::new(
                    health_tx,
                    clock,
                    stop.clone(),
                    PipelineStopSignal::default(),
                );
                let observation = Observation::default();
                let muxer = Arc::new(Mutex::new(ObservedMuxer(observation.clone())));
                let (mut sender, receiver) = mpsc::channel(4);
                sender
                    .try_send(AudioFrame::new(
                        make_test_frame(&info, 480, 0.25),
                        Timestamp::Instant(timestamps.instant()),
                    ))
                    .unwrap();
                if queued_before_cancel {
                    sender
                        .try_send(AudioFrame::new(
                            make_test_frame(&info, 480, 0.5),
                            Timestamp::Instant(timestamps.instant() + Duration::from_millis(10)),
                        ))
                        .unwrap();
                    scope.fail_required("Known source failure before queued drain".into());
                    assert!(stop.is_cancelled());
                    reach_tail_target(timestamps).await;
                }
                let observed = observation.clone();
                let stop_failure =
                    matches!(cause, StopCause::FirstReportedAtSourceStop).then(|| scope.clone());
                scope
                    .run(async {
                        let source = StopReportingSource {
                            info,
                            observation: observed,
                            failure_scope: stop_failure,
                            return_stop_error: matches!(
                                cause,
                                StopCause::MissingCleanupScopeStopError
                            ),
                        };
                        let mut source = ErasedAudioSource::new(source);
                        if matches!(cause, StopCause::MissingCleanupScopeStopError) {
                            source.cleanup_scope = None;
                        }
                        PreparedAudioSources {
                            audio_info: info,
                            audio_rx: receiver,
                            erased_audio_sources: vec![source],
                            has_wireless_source: false,
                        }
                        .configure(
                            &mut context,
                            muxer,
                            stop.clone(),
                            timestamps,
                            None,
                            SharedWallClockPause::new(Arc::new(AtomicBool::new(false))),
                            false,
                            None,
                            None,
                            Arc::new(OnceLock::new()),
                            AudioAnchor::FirstFrame,
                        );
                    })
                    .await;
                if !queued_before_cancel {
                    tokio::time::timeout(
                        Duration::from_secs(1),
                        observation.first_frame.notified(),
                    )
                    .await
                    .unwrap();
                    reach_tail_target(timestamps).await;
                    match cause {
                        StopCause::Healthy
                        | StopCause::LegacyHealthy
                        | StopCause::FirstReportedAtSourceStop
                        | StopCause::MissingCleanupScopeStopError => parent.cancel(),
                        StopCause::CurrentSource => {
                            scope.fail_required("Current source failed".into())
                        }
                        StopCause::SiblingSource => {
                            sibling.fail_required("Sibling source failed".into())
                        }
                    }
                }
                assert!(stop.is_cancelled());
                let tasks = std::mem::take(&mut context.tasks.0);
                assert_eq!(tasks.len(), 1);
                for (name, task) in tasks {
                    assert_eq!(name, "mux-audio");
                    tokio::time::timeout(Duration::from_secs(1), task)
                        .await
                        .unwrap()
                        .unwrap()
                        .unwrap();
                }
                drop(sender);
                let report =
                    tokio::time::timeout(Duration::from_secs(1), parent.cancel_and_join_report())
                        .await
                        .unwrap();
                assert_eq!(
                    report.quiescent,
                    !matches!(cause, StopCause::MissingCleanupScopeStopError),
                );
                assert_eq!(
                    observation
                        .events
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|event| **event == "source-stop")
                        .count(),
                    1
                );
                (observation, report)
            }

            fn assert_only_real(observation: &Observation, expected: &[f32]) {
                let frames = observation.frames.lock().unwrap();
                assert_eq!(frames.len(), expected.len());
                for (index, (frame, value)) in frames.iter().zip(expected).enumerate() {
                    assert_eq!(frame.samples, 480);
                    assert!(frame.pcm.iter().all(|sample| sample == value));
                    assert_eq!(frame.timestamp, Duration::from_millis(index as u64 * 10));
                }
                assert!(!observation.events.lock().unwrap().contains(&"silence"));
            }

            #[tokio::test(flavor = "current_thread")]
            async fn healthy_stop_still_muxes_tail_silence_after_actual_pcm() {
                for cause in [StopCause::Healthy, StopCause::LegacyHealthy] {
                    let (observed, report) = configure_case(cause, false).await;
                    assert!(report.error.is_none());
                    let frames = observed.frames.lock().unwrap();
                    assert!(frames.len() >= 2);
                    assert_eq!(frames[0].samples, 480);
                    assert!(frames[0].pcm.iter().all(|sample| *sample == 0.25));
                    assert!(
                        frames[1..]
                            .iter()
                            .all(|frame| frame.pcm.iter().all(|sample| *sample == 0.0))
                    );
                    assert!(frames[1..].iter().map(|frame| frame.samples).sum::<usize>() >= 4320);
                    assert_eq!(frames[1].timestamp, Duration::from_millis(10));
                    let events = observed.events.lock().unwrap();
                    let stopped = events
                        .iter()
                        .position(|event| *event == "source-stop")
                        .unwrap();
                    let padding = events.iter().position(|event| *event == "silence").unwrap();
                    assert_eq!(stopped < padding, matches!(cause, StopCause::Healthy));
                }
            }

            #[tokio::test(flavor = "current_thread")]
            async fn committed_current_source_failure_prevents_muxed_tail_silence() {
                let (observed, report) = configure_case(StopCause::CurrentSource, false).await;
                assert!(report.error.unwrap().contains("Current source failed"));
                assert_only_real(&observed, &[0.25]);
            }

            #[tokio::test(flavor = "current_thread")]
            async fn committed_sibling_failure_prevents_muxed_tail_silence() {
                let (observed, report) = configure_case(StopCause::SiblingSource, false).await;
                assert!(report.error.unwrap().contains("Sibling source failed"));
                assert_only_real(&observed, &[0.25]);
            }

            #[tokio::test(flavor = "current_thread")]
            async fn failure_cancellation_drains_every_queued_real_frame_without_tail() {
                let (observed, report) = configure_case(StopCause::CurrentSource, true).await;
                assert!(report.error.unwrap().contains("Known source failure"));
                assert_only_real(&observed, &[0.25, 0.5]);
            }

            #[tokio::test(flavor = "current_thread")]
            async fn source_stop_failure_is_recorded_before_padding_decision() {
                for cause in [
                    StopCause::FirstReportedAtSourceStop,
                    StopCause::MissingCleanupScopeStopError,
                ] {
                    let (observed, report) = configure_case(cause, false).await;
                    assert!(report.error.unwrap().contains("during source Stop"));
                    assert_only_real(&observed, &[0.25]);
                    let events = observed.events.lock().unwrap();
                    let failure = events
                        .iter()
                        .position(|event| *event == "source-error")
                        .unwrap();
                    let mux_stop = events
                        .iter()
                        .position(|event| *event == "mux-stop")
                        .unwrap();
                    assert!(failure < mux_stop);
                }
            }
        }
    }
}

#[cfg(test)]
mod build_scope_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FailureStage {
        VideoSetup,
        AudioSetup,
        AudioStart,
        MuxerSetup,
        MuxerPending,
        VideoStart,
        #[cfg(target_os = "macos")]
        VideoStartPending,
        #[cfg(windows)]
        VideoStop,
        MuxSend,
        MuxSendAndVideoStop,
        MuxSendAndAudioStop,
        MuxerFinish,
        MuxerFinishThreadRunning,
        MuxerFinishWriterStalled,
        MuxerFinishSegmentWriterStalled,
        None,
    }

    #[derive(Clone)]
    struct Probe {
        stage: FailureStage,
        cancel: CancellationToken,
        alive: Arc<AtomicUsize>,
        stopped: Arc<AtomicUsize>,
        finished: Arc<AtomicUsize>,
        setup_pending: Arc<tokio::sync::Notify>,
        send_failing_frame: Arc<tokio::sync::Notify>,
    }

    impl Probe {
        fn new(stage: FailureStage, scope: &PipelineBuildScope) -> Self {
            Self {
                stage,
                cancel: scope.cancellation(),
                alive: Arc::new(AtomicUsize::new(0)),
                stopped: Arc::new(AtomicUsize::new(0)),
                finished: Arc::new(AtomicUsize::new(0)),
                setup_pending: Arc::new(tokio::sync::Notify::new()),
                send_failing_frame: Arc::new(tokio::sync::Notify::new()),
            }
        }

        fn fails_mux_send(&self) -> bool {
            matches!(
                self.stage,
                FailureStage::MuxSend
                    | FailureStage::MuxSendAndVideoStop
                    | FailureStage::MuxSendAndAudioStop
            )
        }

        fn task(&self, tasks: &mut TaskPool) {
            self.alive.fetch_add(1, Ordering::AcqRel);
            let probe = self.clone();
            tasks.spawn("resume-owned-setup", async move {
                probe.cancel.cancelled().await;
                probe.alive.fetch_sub(1, Ordering::AcqRel);
                Ok(())
            });
        }
    }

    #[derive(Clone, Copy)]
    struct Frame(Timestamp);

    impl VideoFrame for Frame {
        fn timestamp(&self) -> Timestamp {
            self.0
        }
    }

    struct Video {
        probe: Probe,
        sender: Option<mpsc::Sender<Frame>>,
    }

    impl VideoSource for Video {
        type Config = Probe;
        type Frame = Frame;

        async fn setup(
            probe: Probe,
            sender: mpsc::Sender<Frame>,
            ctx: &mut SetupCtx,
        ) -> anyhow::Result<Self> {
            probe.task(ctx.tasks());
            if probe.stage == FailureStage::VideoSetup {
                anyhow::bail!("video setup fault");
            }
            Ok(Self {
                probe,
                sender: Some(sender),
            })
        }

        fn video_info(&self) -> VideoInfo {
            VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 16, 16, 30)
        }

        fn start(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
            async move {
                if self.probe.stage == FailureStage::VideoStart {
                    anyhow::bail!("video start fault");
                }
                #[cfg(target_os = "macos")]
                if self.probe.stage == FailureStage::VideoStartPending {
                    self.probe.setup_pending.notified().await;
                }
                if self.probe.fails_mux_send()
                    && let Some(mut sender) = self.sender.clone()
                {
                    let send = self.probe.send_failing_frame.clone();
                    tokio::spawn(async move {
                        send.notified().await;
                        let _ = sender.send(Frame(Timestamp::Instant(Instant::now()))).await;
                    });
                }
                Ok(())
            }
            .boxed()
        }

        fn stop(&mut self) -> BoxFuture<'_, anyhow::Result<()>> {
            async move {
                self.probe.stopped.fetch_add(1, Ordering::AcqRel);
                drop(self.sender.take());
                #[cfg(windows)]
                if self.probe.stage == FailureStage::VideoStop {
                    anyhow::bail!("video stop fault");
                }
                if self.probe.stage == FailureStage::MuxSendAndVideoStop {
                    anyhow::bail!("video stop fault");
                }
                Ok(())
            }
            .boxed()
        }
    }

    struct Audio {
        probe: Probe,
        sender: Option<mpsc::Sender<AudioFrame>>,
    }

    impl AudioSource for Audio {
        type Config = Probe;

        fn setup(
            probe: Probe,
            sender: mpsc::Sender<AudioFrame>,
            ctx: &mut SetupCtx,
        ) -> impl Future<Output = anyhow::Result<Self>> + Send + 'static {
            probe.task(ctx.tasks());
            let result = if probe.stage == FailureStage::AudioSetup {
                Err(anyhow!("audio setup fault"))
            } else {
                Ok(Self {
                    probe,
                    sender: Some(sender),
                })
            };
            future::ready(result)
        }

        fn audio_info(&self) -> AudioInfo {
            AudioInfo::new_raw(
                cap_media_info::Sample::F32(cap_media_info::Type::Packed),
                48_000,
                2,
            )
        }

        async fn start(&mut self) -> anyhow::Result<()> {
            if self.probe.stage == FailureStage::AudioStart {
                anyhow::bail!("audio start fault");
            }
            Ok(())
        }

        async fn stop(&mut self) -> anyhow::Result<()> {
            self.probe.stopped.fetch_add(1, Ordering::AcqRel);
            drop(self.sender.take());
            if self.probe.stage == FailureStage::MuxSendAndAudioStop {
                anyhow::bail!("audio stop fault");
            }
            Ok(())
        }
    }

    struct Encoder(Probe);

    impl Muxer for Encoder {
        type Config = Probe;

        async fn setup(
            probe: Probe,
            _: PathBuf,
            _: Option<VideoInfo>,
            _: Option<AudioInfo>,
            _: Arc<AtomicBool>,
            tasks: &mut TaskPool,
        ) -> anyhow::Result<Self> {
            probe.task(tasks);
            if probe.stage == FailureStage::MuxerSetup {
                anyhow::bail!("muxer setup fault");
            }
            if probe.stage == FailureStage::MuxerPending {
                probe.setup_pending.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(Self(probe))
        }

        fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
            self.0.finished.fetch_add(1, Ordering::AcqRel);
            if self.0.stage == FailureStage::MuxerFinish {
                anyhow::bail!("Failed to finish MP4 encoder: NotWriting");
            }
            if self.0.stage == FailureStage::MuxerFinishThreadRunning {
                return Ok(Err(anyhow::Error::new(BlockingThreadStillRunning(
                    "encoder thread did not finish within 5s".into(),
                ))));
            }
            if self.0.stage == FailureStage::MuxerFinishWriterStalled {
                return Err(cap_enc_ffmpeg::ogg::FinishError::StorageStalled(
                    cap_enc_ffmpeg::StorageStalled,
                )
                .into());
            }
            if self.0.stage == FailureStage::MuxerFinishSegmentWriterStalled {
                return Err(std::io::Error::from(cap_enc_ffmpeg::StorageStalled).into());
            }
            Ok(Ok(()))
        }
    }

    impl VideoMuxer for Encoder {
        type VideoFrame = Frame;
        fn send_video_frame(&mut self, _: Frame, _: Duration) -> anyhow::Result<()> {
            if self.0.fails_mux_send() {
                anyhow::bail!("mux send fault");
            }
            Ok(())
        }
    }

    /// A failed task already ended the pipeline: every task exited and the
    /// video source stopped. Stop must say capture stopped and hand back the
    /// failure as unusable media, with or without a build scope.
    #[tokio::test]
    async fn stop_after_a_task_failure_confirms_capture_stopped() {
        for scoped in [true, false] {
            let scope = PipelineBuildScope::new();
            let probe = Probe::new(FailureStage::MuxSend, &scope);
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("failed.mp4");
            let build = OutputPipeline::builder(path.clone())
                .with_video::<Video>(probe.clone())
                .build::<Encoder>(probe.clone());
            let pipeline = if scoped {
                finish_pipeline_startup(&scope, build).await
            } else {
                build.await
            }
            .unwrap();
            probe.cancel.cancel();
            probe.send_failing_frame.notify_one();
            let failure = tokio::time::timeout(Duration::from_secs(5), pipeline.done_fut())
                .await
                .unwrap()
                .unwrap_err();
            assert!(failure.to_string().contains("Task mux-video failed"));

            let outcome =
                tokio::time::timeout(Duration::from_secs(5), pipeline.stop_with_outcome())
                    .await
                    .unwrap()
                    .unwrap_or_else(|error| {
                        panic!("scoped {scoped}: capture had stopped, but Stop failed: {error:#}")
                    });
            let media_error = outcome.media_error.expect("the failure must stay visible");
            assert!(format!("{media_error:#}").contains("mux send fault"));
            assert_eq!(outcome.finished.path, path);
            assert_eq!(probe.stopped.load(Ordering::Acquire), 1);
            assert_eq!(probe.finished.load(Ordering::Acquire), 1);
            assert_eq!(probe.alive.load(Ordering::Acquire), 0);
        }
    }

    /// A video source that could not confirm its stop may still be capturing,
    /// so Stop stays unconfirmed even though the pipeline already failed.
    #[tokio::test]
    async fn stop_after_a_task_failure_stays_unconfirmed_when_the_source_stop_fails() {
        for (scoped, stage) in [true, false].into_iter().flat_map(|scoped| {
            [
                FailureStage::MuxSendAndVideoStop,
                FailureStage::MuxSendAndAudioStop,
            ]
            .map(|stage| (scoped, stage))
        }) {
            let scope = PipelineBuildScope::new();
            let probe = Probe::new(stage, &scope);
            let directory = tempfile::tempdir().unwrap();
            let builder = OutputPipeline::builder(directory.path().join("failed.mp4"))
                .with_video::<Video>(probe.clone());
            let build = if stage == FailureStage::MuxSendAndAudioStop {
                builder
                    .with_audio_source::<Audio>(probe.clone())
                    .build::<Encoder>(probe.clone())
                    .boxed()
            } else {
                builder.build::<Encoder>(probe.clone()).boxed()
            };
            let pipeline = if scoped {
                finish_pipeline_startup(&scope, build).await
            } else {
                build.await
            }
            .unwrap();
            probe.cancel.cancel();
            probe.send_failing_frame.notify_one();
            tokio::time::timeout(Duration::from_secs(5), pipeline.done_fut())
                .await
                .unwrap()
                .unwrap_err();
            let result = tokio::time::timeout(Duration::from_secs(5), pipeline.stop_with_outcome())
                .await
                .unwrap();
            assert!(
                result.is_err(),
                "scoped {scoped}: Stop claimed capture stopped"
            );
            assert!(probe.stopped.load(Ordering::Acquire) >= 1);
        }
    }

    /// An encoder that fails to finish during Stop (AVFoundation's
    /// `NotWriting`) leaves nothing capturing either.
    #[tokio::test]
    async fn encoder_finish_failure_at_stop_confirms_capture_stopped() {
        let scope = PipelineBuildScope::new();
        let probe = Probe::new(FailureStage::MuxerFinish, &scope);
        let directory = tempfile::tempdir().unwrap();
        let pipeline = finish_pipeline_startup(
            &scope,
            OutputPipeline::builder(directory.path().join("display.mp4"))
                .with_video::<Video>(probe.clone())
                .build::<Encoder>(probe.clone()),
        )
        .await
        .unwrap();
        probe.cancel.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(5), pipeline.stop_with_outcome())
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("capture had stopped, but Stop failed: {error:#}"));
        assert!(
            format!("{:#}", outcome.media_error.unwrap()).contains("NotWriting"),
            "the encoder failure must stay visible"
        );
        assert_eq!(probe.stopped.load(Ordering::Acquire), 1);
    }

    /// An encoder thread or output writer that did not finish may still be
    /// writing, so that stop stays unconfirmed.
    #[tokio::test]
    async fn encoder_or_writer_still_running_at_stop_stays_unconfirmed() {
        for stage in [
            FailureStage::MuxerFinishThreadRunning,
            FailureStage::MuxerFinishWriterStalled,
            FailureStage::MuxerFinishSegmentWriterStalled,
        ] {
            encoder_still_running_case(stage).await;
        }
    }

    async fn encoder_still_running_case(stage: FailureStage) {
        let scope = PipelineBuildScope::new();
        let probe = Probe::new(stage, &scope);
        let directory = tempfile::tempdir().unwrap();
        let pipeline = finish_pipeline_startup(
            &scope,
            OutputPipeline::builder(directory.path().join("display.mp4"))
                .with_video::<Video>(probe.clone())
                .build::<Encoder>(probe.clone()),
        )
        .await
        .unwrap();
        probe.cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), pipeline.stop_with_outcome())
            .await
            .unwrap();
        let Err(error) = result else {
            panic!("Stop claimed capture stopped while the encoder or writer ran");
        };
        let error = format!("{error:#}");
        assert!(
            error.contains("did not finish") || error.contains("storage stalled"),
            "{error}"
        );
    }

    impl AudioMuxer for Encoder {
        fn send_audio_frame(&mut self, _: AudioFrame, _: Duration) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn windows_failed_audio_setup_joins_workers_using_the_pipeline_stop_token() {
        let scope = PipelineBuildScope::new();
        let exited = Arc::new(AtomicUsize::new(0));
        let observed = exited.clone();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            finish_pipeline_startup(&scope, async move {
                let build = BuildCtx::new();
                let mut setup = SetupCtx::new(
                    build.health_tx.clone(),
                    MasterClock::new(Timestamps::now(), 48_000),
                    build.stop_token.clone(),
                    build.stop_signal.clone(),
                );
                let cancel = setup.stop_token().child_token();
                setup.tasks().spawn("system-audio", {
                    let cancel = cancel.clone();
                    let exited = observed.clone();
                    async move {
                        cancel.cancelled().await;
                        exited.fetch_add(1, Ordering::AcqRel);
                        Ok(())
                    }
                });
                let runtime = tokio::runtime::Handle::current();
                setup.tasks().spawn_thread("system-audio-watcher", move || {
                    runtime.block_on(cancel.cancelled());
                    observed.fetch_add(1, Ordering::AcqRel);
                    Ok(())
                });
                Err::<(), _>(anyhow!("initial loopback creation failed"))
            }),
        )
        .await
        .unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("initial loopback creation failed")
        );
        assert_eq!(exited.load(Ordering::Acquire), 2);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_committed_pipeline_propagates_source_stop_failure() {
        let scope = PipelineBuildScope::new();
        let probe = Probe::new(FailureStage::VideoStop, &scope);
        let directory = tempfile::tempdir().unwrap();
        let pipeline = finish_pipeline_startup(
            &scope,
            OutputPipeline::builder(directory.path().join("stop-fault.mp4"))
                .with_video::<Video>(probe.clone())
                .build::<Encoder>(probe.clone()),
        )
        .await
        .unwrap();
        probe.cancel.cancel();
        let Err(error) = pipeline.stop().await else {
            panic!("video stop should fail");
        };
        assert!(format!("{error:#}").contains("video stop fault"));
        assert_eq!(probe.alive.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn windows_startup_failure_joins_actual_pipeline_tasks_before_return() {
        for stage in [
            FailureStage::VideoSetup,
            FailureStage::AudioSetup,
            FailureStage::MuxerSetup,
            FailureStage::VideoStart,
        ] {
            let scope = PipelineBuildScope::new();
            let probe = Probe::new(stage, &scope);
            let directory = tempfile::tempdir().unwrap();
            let result = tokio::time::timeout(
                Duration::from_secs(3),
                finish_pipeline_startup(
                    &scope,
                    OutputPipeline::builder(directory.path().join("unused.mp4"))
                        .with_video::<Video>(probe.clone())
                        .with_audio_source::<Audio>(probe.clone())
                        .build::<Encoder>(probe.clone()),
                ),
            )
            .await
            .unwrap();
            assert!(result.is_err());
            assert_eq!(probe.alive.load(Ordering::Acquire), 0);
            assert!(!scope.is_committed());
        }
    }

    #[tokio::test]
    async fn late_requested_track_failure_joins_the_started_screen() {
        for stage in [
            FailureStage::VideoSetup,
            FailureStage::AudioSetup,
            FailureStage::AudioStart,
        ] {
            let scope = PipelineBuildScope::new();
            let screen = Probe::new(FailureStage::None, &scope);
            let requested = Probe::new(stage, &scope);
            let directory = tempfile::tempdir().unwrap();
            let result = finish_pipeline_startup(&scope, async {
                let _screen = OutputPipeline::builder(directory.path().join("screen.mp4"))
                    .with_video::<Video>(screen.clone())
                    .build::<Encoder>(screen.clone())
                    .await?;
                if stage == FailureStage::VideoSetup {
                    OutputPipeline::builder(directory.path().join("camera.mp4"))
                        .with_video::<Video>(requested.clone())
                        .build::<Encoder>(requested.clone())
                        .await?;
                } else {
                    OutputPipeline::builder(directory.path().join("audio.mp4"))
                        .with_audio_source::<Audio>(requested.clone())
                        .build::<Encoder>(requested.clone())
                        .await?;
                }
                Ok(())
            })
            .await;
            assert!(result.is_err());
            assert_eq!(screen.alive.load(Ordering::Acquire), 0);
            assert_eq!(requested.alive.load(Ordering::Acquire), 0);
            assert_eq!(screen.stopped.load(Ordering::Acquire), 1);
            assert!(!scope.is_committed());
        }
    }

    #[tokio::test]
    async fn dropped_windows_startup_cancels_owned_work() {
        let scope = PipelineBuildScope::new();
        let entered = Arc::new(tokio::sync::Notify::new());
        let ready = entered.clone();
        let owned = scope.clone();
        let task = tokio::spawn(async move {
            finish_pipeline_startup(&owned, async {
                ready.notify_one();
                std::future::pending::<anyhow::Result<()>>().await
            })
            .await
        });
        entered.notified().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(scope.cancellation().is_cancelled());
        assert!(!scope.is_committed());
    }

    #[tokio::test]
    async fn windows_startup_success_commits_the_actual_pipeline() {
        let scope = PipelineBuildScope::new();
        let probe = Probe::new(FailureStage::None, &scope);
        let directory = tempfile::tempdir().unwrap();
        let pipeline = finish_pipeline_startup(
            &scope,
            OutputPipeline::builder(directory.path().join("unused.mp4"))
                .with_video::<Video>(probe.clone())
                .build::<Encoder>(probe.clone()),
        )
        .await
        .unwrap();
        assert!(scope.is_committed());
        probe.cancel.cancel();
        pipeline.stop().await.unwrap();
        assert_eq!(probe.alive.load(Ordering::Acquire), 0);
        assert_eq!(probe.stopped.load(Ordering::Acquire), 1);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_segment_startup_keeps_video_start_concurrent() {
        let scope = PipelineBuildScope::new_macos_segment();
        let probe = Probe::new(FailureStage::VideoStartPending, &scope);
        let directory = tempfile::tempdir().unwrap();
        let pipeline = tokio::time::timeout(
            Duration::from_secs(2),
            finish_pipeline_startup(
                &scope,
                OutputPipeline::builder(directory.path().join("screen.mp4"))
                    .with_video::<Video>(probe.clone())
                    .build::<Encoder>(probe.clone()),
            ),
        )
        .await
        .expect("camera and microphone setup must not wait for screen startup")
        .unwrap();
        assert!(scope.is_committed());
        probe.setup_pending.notify_one();
        tokio::task::yield_now().await;
        probe.cancel.cancel();
        pipeline.stop().await.unwrap();
        assert_eq!(probe.alive.load(Ordering::Acquire), 0);
        assert_eq!(probe.stopped.load(Ordering::Acquire), 1);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn stopping_a_resumed_segment_while_its_source_starts_is_a_clean_stop() {
        let scope = PipelineBuildScope::new_macos_segment();
        let probe = Probe::new(FailureStage::VideoStartPending, &scope);
        let directory = tempfile::tempdir().unwrap();
        let pipeline = finish_pipeline_startup(
            &scope,
            OutputPipeline::builder(directory.path().join("screen.mp4"))
                .with_video::<Video>(probe.clone())
                .build::<Encoder>(probe.clone()),
        )
        .await
        .unwrap();
        assert!(scope.is_committed());
        probe.cancel.cancel();
        let release = probe.setup_pending.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            release.notify_one();
        });
        tokio::time::timeout(Duration::from_secs(5), pipeline.stop())
            .await
            .expect("stop must not hang on a starting source")
            .expect("a stop that lands while the source starts is a clean stop");
        assert_eq!(probe.alive.load(Ordering::Acquire), 0);
        assert_eq!(probe.stopped.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn windows_failed_startup_does_not_finish_before_held_cleanup() {
        let scope = PipelineBuildScope::new();
        let (release, hold) = oneshot::channel();
        let (entered, ready) = oneshot::channel();
        let scoped = scope.clone();
        let task = tokio::spawn(async move {
            finish_pipeline_startup(&scoped, async {
                let completion = PipelineBuildScope::current().unwrap().task_completion();
                tokio::spawn(async move {
                    let _completion = completion;
                    let _ = entered.send(());
                    let _ = hold.await;
                });
                Err::<(), _>(anyhow!("StartCapture failed"))
            })
            .await
        });
        ready.await.unwrap();
        assert!(!task.is_finished());
        assert!(scope.idle_report().is_none());
        release.send(()).unwrap();
        let error = task.await.unwrap().unwrap_err();
        assert!(format!("{error:#}").contains("StartCapture failed"));
        let report = scope.idle_report().expect("cleanup should be joined");
        assert!(report.quiescent);
    }

    #[tokio::test]
    async fn windows_pipeline_failure_before_actor_return_cannot_commit() {
        let scope = PipelineBuildScope::new();
        let token = CancellationToken::new();
        scope.register_token(token.clone());
        let result = finish_pipeline_startup(&scope, async {
            token.cancel();
            Ok(())
        })
        .await;
        assert!(result.is_err());
        assert!(!scope.is_committed());
    }

    #[tokio::test]
    async fn windows_cancelled_startup_never_commits_success() {
        let scope = PipelineBuildScope::new();
        scope.cancel();
        assert!(
            finish_pipeline_startup(&scope, async { Ok(()) })
                .await
                .is_err()
        );
        assert!(!scope.is_committed());
    }

    #[tokio::test]
    async fn failed_build_stages_join_owned_tasks_and_stop_prepared_sources() {
        for (stage, stops) in [
            (FailureStage::VideoSetup, 0),
            (FailureStage::AudioSetup, 1),
            (FailureStage::AudioStart, 2),
            (FailureStage::MuxerSetup, 2),
            (FailureStage::VideoStart, 2),
        ] {
            let scope = PipelineBuildScope::new();
            let probe = Probe::new(stage, &scope);
            let directory = tempfile::tempdir().unwrap();
            let built = scope
                .run(
                    OutputPipeline::builder(directory.path().join("unused.mp4"))
                        .with_video::<Video>(probe.clone())
                        .with_audio_source::<Audio>(probe.clone())
                        .build::<Encoder>(probe.clone()),
                )
                .await;
            assert!(built.is_err());
            tokio::time::timeout(Duration::from_secs(2), scope.cancel_and_join())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(probe.alive.load(Ordering::Acquire), 0);
            assert_eq!(probe.stopped.load(Ordering::Acquire), stops);
            if stage == FailureStage::VideoStart {
                assert_eq!(probe.finished.load(Ordering::Acquire), 1);
            }
        }
    }

    #[tokio::test]
    async fn later_track_failure_joins_already_built_capture_and_finalization() {
        let scope = PipelineBuildScope::new();
        let probe = Probe::new(FailureStage::None, &scope);
        let directory = tempfile::tempdir().unwrap();
        let built = scope
            .run(
                OutputPipeline::builder(directory.path().join("unused.mp4"))
                    .with_video::<Video>(probe.clone())
                    .with_audio_source::<Audio>(probe.clone())
                    .build::<Encoder>(probe.clone()),
            )
            .await
            .unwrap();
        drop(built);
        tokio::time::timeout(Duration::from_secs(2), scope.cancel_and_join())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(probe.alive.load(Ordering::Acquire), 0);
        assert_eq!(probe.stopped.load(Ordering::Acquire), 2);
        assert_eq!(probe.finished.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn cancellation_waits_for_actual_native_thread_exit() {
        let scope = PipelineBuildScope::new();
        let (release, wait) = std::sync::mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        scope
            .run(async {
                let mut tasks = TaskPool::default();
                let exited = exited.clone();
                tasks.spawn_thread("owned-native-setup", move || {
                    wait.recv().unwrap();
                    exited.store(true, Ordering::Release);
                    Ok(())
                });
                drop(tasks);
            })
            .await;
        let cleanup = scope.cancel_and_join();
        tokio::pin!(cleanup);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut cleanup)
                .await
                .is_err()
        );
        assert!(!exited.load(Ordering::Acquire));
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), cleanup)
            .await
            .unwrap()
            .unwrap();
        assert!(exited.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn cleanup_errors_cannot_report_quiescent_success() {
        let scope = PipelineBuildScope::new();
        scope.spawn_cleanup(async { Err(anyhow!("native stop refused")) });
        assert!(
            scope
                .cancel_and_join()
                .await
                .unwrap_err()
                .contains("native stop refused")
        );
    }

    #[tokio::test]
    async fn task_error_does_not_detach_other_owned_cleanup() {
        let scope = PipelineBuildScope::new();
        let (release, wait) = std::sync::mpsc::channel();
        scope
            .run(async {
                let mut tasks = TaskPool::default();
                tasks.spawn("failure", async { Err(anyhow!("setup fault")) });
                tasks.spawn_thread("slow-cleanup", move || {
                    wait.recv().unwrap();
                    Ok(())
                });
                drop(tasks);
            })
            .await;
        let cleanup = scope.cancel_and_join();
        tokio::pin!(cleanup);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut cleanup)
                .await
                .is_err()
        );
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), cleanup)
            .await
            .unwrap()
            .unwrap();
    }
    #[tokio::test]
    async fn cancelled_build_drops_prepared_sources_and_joins_partial_muxer_work() {
        let scope = PipelineBuildScope::new();
        let probe = Probe::new(FailureStage::MuxerPending, &scope);
        let directory = tempfile::tempdir().unwrap();
        let mut build = Box::pin(
            scope.run(
                OutputPipeline::builder(directory.path().join("discarded.mp4"))
                    .with_video::<Video>(probe.clone())
                    .with_audio_source::<Audio>(probe.clone())
                    .build::<Encoder>(probe.clone()),
            ),
        );
        tokio::select! {
            _ = probe.setup_pending.notified() => {},
            _ = &mut build => panic!("Muxer should remain pending"),
        }
        drop(build);
        tokio::time::timeout(Duration::from_secs(2), scope.cancel_and_join())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(probe.alive.load(Ordering::Acquire), 0);
        assert_eq!(probe.stopped.load(Ordering::Acquire), 2);
        assert_eq!(probe.finished.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn committed_scope_ignores_late_waiter_cancellation() {
        let scope = PipelineBuildScope::new();
        let native_stop = CancellationToken::new();
        scope.register_token(native_stop.clone());
        assert!(scope.commit());
        scope.cancel();
        assert!(!native_stop.is_cancelled());
        assert!(!scope.cancellation().is_cancelled());
        let cancelled = PipelineBuildScope::new();
        cancelled.cancel();
        assert!(!cancelled.commit());
    }

    #[tokio::test]
    async fn scoped_child_registration_is_joined_after_parent_exits() {
        let scope = PipelineBuildScope::new();
        let child_started = Arc::new(tokio::sync::Notify::new());
        let child_release = Arc::new(tokio::sync::Notify::new());
        scope
            .run(async {
                let child_started = child_started.clone();
                let child_release = child_release.clone();
                drop(spawn_capture_task(async move {
                    drop(spawn_capture_task(async move {
                        child_started.notify_one();
                        child_release.notified().await;
                    }));
                }));
            })
            .await;
        child_started.notified().await;
        let joining = scope.cancel_and_join();
        tokio::pin!(joining);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut joining)
                .await
                .is_err()
        );
        child_release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), joining)
            .await
            .unwrap()
            .unwrap();
    }
}

#[cfg(test)]
mod lifetime_scope_tests {
    use super::*;

    #[test]
    fn cancelled_countdown_cannot_create_an_audio_track_from_silence() {
        let gate = RecordingStartGate::new();
        gate.hold_failsafe();
        let mut state = StartGateState::new(Some(gate.clone()));
        assert!(!state.allows_audio_padding());
        assert!(StartGateState::new(None).allows_audio_padding());
        state.admitted = true;
        assert!(state.allows_audio_padding());
        state.admitted = false;
        assert!(gate.arm());
        assert!(state.allows_audio_padding());
    }

    #[test]
    fn healthy_stop_remains_eligible_for_audio_tail_padding() {
        let scope = PipelineBuildScope::new_lifetime();
        scope.cancel();
        assert!(!scope.has_recorded_error());
    }

    #[test]
    fn required_source_failure_disallows_audio_tail_padding() {
        let scope = PipelineBuildScope::new_lifetime();
        scope.fail_required("Requested microphone ended".into());
        assert!(scope.cancellation().is_cancelled());
        assert!(scope.has_recorded_error());
    }

    #[test]
    fn uncertain_cleanup_disallows_audio_tail_padding() {
        let scope = PipelineBuildScope::new_lifetime();
        scope.record_cleanup_error("Source completion missing".into());
        assert!(scope.has_recorded_error());
    }

    #[tokio::test]
    async fn interrupted_join_keeps_actual_work_registered_for_next_waiter() {
        let scope = PipelineBuildScope::new_lifetime();
        let completion = scope.task_completion();
        let first_scope = scope.clone();
        let first = tokio::spawn(async move { first_scope.cancel_and_join_report().await });
        tokio::task::yield_now().await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        let joining = scope.cancel_and_join_report();
        tokio::pin!(joining);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut joining)
                .await
                .is_err()
        );
        drop(completion);
        let report = joining.await;
        assert!(report.quiescent);
        assert!(report.error.is_none());
    }

    #[tokio::test]
    async fn concurrent_joiners_cannot_consume_each_others_acknowledgements() {
        let scope = PipelineBuildScope::new_lifetime();
        let completion = scope.task_completion();
        let joining = async {
            tokio::join!(
                scope.cancel_and_join_report(),
                scope.cancel_and_join_report()
            )
        };
        tokio::pin!(joining);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut joining)
                .await
                .is_err()
        );
        drop(completion);
        let (first, second) = joining.await;
        assert!(first.quiescent && second.quiescent);
    }

    #[tokio::test]
    async fn lifetime_registry_prunes_completed_generations() {
        let scope = PipelineBuildScope::new_lifetime();
        for _ in 0..1024 {
            drop(scope.task_completion());
        }
        assert_eq!(scope.0.completions.lock().unwrap().len(), 1);
        assert!(scope.cancel_and_join_report().await.quiescent);
        assert!(scope.0.completions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn lost_acknowledgement_is_unconfirmed_but_joined_finalization_error_is_not() {
        let scope = PipelineBuildScope::new_lifetime();
        let mut completion = scope.task_completion();
        drop(completion.sender.take());
        drop(completion);
        let report = scope.cancel_and_join_report().await;
        assert!(!report.quiescent);
        assert!(report.error.unwrap().contains("lost its completion"));

        let joined = PipelineBuildScope::new_lifetime();
        joined.record_finalization_error("encoder finish failed".into());
        let report = joined.cancel_and_join_report().await;
        assert!(report.quiescent);
        assert!(report.error.unwrap().contains("encoder finish failed"));

        let studio = PipelineBuildScope::new();
        studio.record_finalization_error("encoder finish failed".into());
        assert!(!studio.cancel_and_join_report().await.quiescent);
    }

    struct BlockingFinalizer {
        release: std::sync::mpsc::Receiver<()>,
        started: Option<oneshot::Sender<()>>,
    }
    impl Muxer for BlockingFinalizer {
        type Config = Self;
        async fn setup(
            config: Self::Config,
            _: PathBuf,
            _: Option<VideoInfo>,
            _: Option<AudioInfo>,
            _: Arc<AtomicBool>,
            _: &mut TaskPool,
        ) -> anyhow::Result<Self> {
            Ok(config)
        }
        fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
            self.started.take().unwrap().send(()).unwrap();
            self.release.recv().unwrap();
            Ok(Ok(()))
        }
    }

    #[tokio::test]
    async fn aborted_finalizer_waiter_does_not_acknowledge_running_blocking_body() {
        let scope = PipelineBuildScope::new_lifetime();
        let (release, blocked) = std::sync::mpsc::channel();
        let (started, entered) = oneshot::channel();
        let muxer = Arc::new(futures::lock::Mutex::new(BlockingFinalizer {
            release: blocked,
            started: Some(started),
        }));
        let worker_scope = scope.clone();
        let waiter = tokio::spawn(async move {
            finish_muxer_owned(muxer.lock_owned().await, Duration::ZERO, &worker_scope).await
        });
        entered.await.unwrap();
        assert_eq!(scope.0.completions.lock().unwrap().len(), 1);
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        let joining = scope.cancel_and_join_report();
        tokio::pin!(joining);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut joining)
                .await
                .is_err()
        );
        release.send(()).unwrap();
        assert!(joining.await.quiescent);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod studio_parent_lifetime_tests {
    use super::*;

    #[test]
    fn committed_source_failure_disallows_sibling_audio_tail_padding() {
        let parent = PipelineBuildScope::new_lifetime();
        let source = parent.child_transaction();
        let sibling = parent.child_transaction();
        assert!(source.commit());
        assert!(sibling.commit());
        source.fail_required("Requested microphone ended".into());
        assert!(source.has_recorded_error());
        assert!(parent.has_recorded_error());
        assert!(sibling.has_recorded_error());
    }

    #[test]
    fn discarded_transaction_does_not_disable_healthy_parent_audio_padding() {
        let parent = PipelineBuildScope::new_lifetime();
        let discarded = parent.child_transaction();
        discarded.record_finalization_error("Abandoned setup failed".into());
        discarded.cancel();
        assert!(discarded.has_recorded_error());
        assert!(!parent.has_recorded_error());
    }

    #[tokio::test]
    async fn committed_transaction_keeps_actual_writer_owned_by_parent() {
        let parent = PipelineBuildScope::new_lifetime();
        let child = parent.child_transaction();
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        child
            .run(async {
                let mut tasks = TaskPool::default();
                tasks.spawn_thread("studio-test-writer", move || {
                    let _ = started_tx.send(());
                    release_rx.blocking_recv().map_err(anyhow::Error::from)?;
                    Ok(())
                });
            })
            .await;
        started_rx.await.unwrap();
        assert!(child.commit());
        let joining = tokio::spawn({
            let parent = parent.clone();
            async move { parent.cancel_and_join_report().await }
        });
        tokio::task::yield_now().await;
        assert!(!joining.is_finished());
        release_tx.send(()).unwrap();
        assert!(joining.await.unwrap().quiescent);
    }

    #[tokio::test]
    async fn committed_transaction_tokens_still_receive_parent_stop() {
        let parent = PipelineBuildScope::new_lifetime();
        let child = parent.child_transaction();
        let token = CancellationToken::new();
        child.register_token(token.clone());
        assert!(child.commit());
        child.cancel();
        assert!(!token.is_cancelled());
        parent.cancel();
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn discarded_transaction_does_not_cancel_healthy_parent() {
        let parent = PipelineBuildScope::new_lifetime();
        let child = parent.child_transaction();
        child.cancel();
        assert!(!parent.cancellation().is_cancelled());
        assert!(child.cancel_and_join_report().await.quiescent);
    }

    #[tokio::test]
    async fn caught_cleanup_failure_after_commit_remains_parent_uncertainty() {
        let parent = PipelineBuildScope::new_lifetime();
        let child = parent.child_transaction();
        assert!(child.commit());
        child.spawn_cleanup(async { Err(anyhow!("native source stop failed")) });
        let report = parent.cancel_and_join_report().await;
        assert!(!report.quiescent);
        assert!(report.error.unwrap().contains("native source stop failed"));
    }

    #[tokio::test]
    async fn panic_in_committed_child_is_not_a_joined_parent_acknowledgement() {
        let parent = PipelineBuildScope::new_lifetime();
        let child = parent.child_transaction();
        let completion = child.task_completion();
        assert!(child.commit());
        let task = tokio::spawn(async move {
            let _completion = completion;
            panic!("owned writer panic");
        });
        assert!(task.await.is_err());
        let report = parent.cancel_and_join_report().await;
        assert!(!report.quiescent);
        assert!(report.error.is_some());
    }
}
