use crate::{
    output_pipeline::{
        AudioFrame, AudioMuxer, BlockingThreadFinish, DiskSpaceMonitor, DiskSpacePollResult,
        HealthSender, Muxer, NoVideoFramesCaptured, PipelineHealthEvent, SharedHealthSender,
        TaskPool, VideoFrame, VideoMuxer, emit_health, wait_for_blocking_thread_finish,
    },
    sources::screen_capture,
};
use anyhow::anyhow;
use cap_enc_avfoundation::QueueFrameError;
use cap_media_info::{AudioInfo, VideoInfo};
use cap_timestamp::Timestamp;
use cap_utils::macos_qos::{MacOsQosClass, set_current_thread_qos};
use cidre::arc;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize},
        mpsc::{SyncSender, sync_channel},
    },
    thread::JoinHandle,
    time::Duration,
};
use tracing::*;

const DEFAULT_MP4_MUXER_BUFFER_SIZE: usize = 60;
const DEFAULT_MP4_MUXER_BUFFER_SIZE_INSTANT: usize = 240;
const DEFAULT_MP4_AUDIO_FINISH_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_MP4_AUDIO_FINISH_TIMEOUT_INSTANT: Duration = Duration::from_secs(8);

const DISK_SPACE_MIN_START_BYTES: u64 = 500 * 1024 * 1024;

fn boost_encoder_thread_qos() {
    let result = set_current_thread_qos(MacOsQosClass::UserInitiated);
    if result != 0 {
        warn!(result, "pthread_set_qos_class_self_np failed");
    }
}

// Refuse to start any AVAssetWriter recording (studio, instant, camera)
// without headroom: a writer that dies on a failed async write mid-recording
// loses its moov, so the clean refusal up front is strictly better.
fn check_disk_space_to_start(output_path: &std::path::Path) -> anyhow::Result<()> {
    match cap_utils::disk_space::free_bytes_for_path(output_path) {
        Ok(available) => {
            info!(
                available_mb = available / (1024 * 1024),
                "Disk space check before recording start"
            );
            if available < DISK_SPACE_MIN_START_BYTES {
                return Err(anyhow!(
                    "Insufficient disk space to start recording: {}MB available, {}MB required",
                    available / (1024 * 1024),
                    DISK_SPACE_MIN_START_BYTES / (1024 * 1024)
                ));
            }
        }
        Err(err) => {
            debug!(error = %err, "Disk space preflight probe failed; starting anyway");
        }
    }
    Ok(())
}

fn get_mp4_muxer_buffer_size(instant_mode: bool) -> usize {
    std::env::var("CAP_MP4_MUXER_BUFFER_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(if instant_mode {
            DEFAULT_MP4_MUXER_BUFFER_SIZE_INSTANT
        } else {
            DEFAULT_MP4_MUXER_BUFFER_SIZE
        })
}

fn get_mp4_audio_finish_timeout(instant_mode: bool) -> Duration {
    if instant_mode {
        DEFAULT_MP4_AUDIO_FINISH_TIMEOUT_INSTANT
    } else {
        DEFAULT_MP4_AUDIO_FINISH_TIMEOUT
    }
}

type SharedFatalError = Arc<Mutex<Option<String>>>;

fn set_fatal_error(fatal_error: &SharedFatalError, message: String) {
    if let Ok(mut slot) = fatal_error.lock() {
        if slot.is_none() {
            error!("{message}");
            *slot = Some(message);
        }
    } else {
        error!("Failed to record fatal encoder error");
    }
}

fn fatal_error_message(fatal_error: &SharedFatalError) -> Option<String> {
    fatal_error
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned())
}

fn wait_for_worker(
    handle: JoinHandle<anyhow::Result<()>>,
    timeout: Duration,
    worker_name: &str,
) -> anyhow::Result<()> {
    match wait_for_blocking_thread_finish(handle, timeout, worker_name) {
        BlockingThreadFinish::Clean => Ok(()),
        BlockingThreadFinish::Failed(error) | BlockingThreadFinish::TimedOut(error) => Err(error),
    }
}

struct ChannelPressureTracker {
    depth: Arc<std::sync::atomic::AtomicUsize>,
    capacity: usize,
    last_warning: std::time::Instant,
}

impl ChannelPressureTracker {
    fn new(capacity: usize) -> (Self, Arc<std::sync::atomic::AtomicUsize>) {
        let depth = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (
            Self {
                depth: depth.clone(),
                capacity,
                last_warning: std::time::Instant::now(),
            },
            depth,
        )
    }

    fn on_send(&mut self) {
        let current = self
            .depth
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1);
        let threshold = (self.capacity * 4) / 5;
        if current > threshold && self.last_warning.elapsed() >= Duration::from_secs(5) {
            self.last_warning = std::time::Instant::now();
            warn!(
                depth = current,
                capacity = self.capacity,
                fill_pct = format!("{:.0}%", 100.0 * current as f64 / self.capacity as f64),
                "Encoder channel pressure high (>80%)"
            );
        }
    }

    fn on_recv(depth: &AtomicUsize) {
        let _ = depth.fetch_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |value| Some(value.saturating_sub(1)),
        );
    }

    fn on_send_failed(&self) {
        Self::on_recv(&self.depth);
    }
}

struct FrameDropTracker {
    drops_in_window: u32,
    frames_in_window: u32,
    total_drops: u64,
    total_frames: u64,
    last_check: std::time::Instant,
    health_tx: Option<HealthSender>,
    health_emitted: bool,
    source: &'static str,
}

impl FrameDropTracker {
    fn new(health_tx: Option<HealthSender>, source: &'static str) -> Self {
        Self {
            drops_in_window: 0,
            frames_in_window: 0,
            total_drops: 0,
            total_frames: 0,
            last_check: std::time::Instant::now(),
            health_tx,
            health_emitted: false,
            source,
        }
    }

    fn record_frame(&mut self) {
        self.frames_in_window += 1;
        self.total_frames += 1;
        self.check_drop_rate();
    }

    fn record_drop(&mut self) {
        self.drops_in_window += 1;
        self.total_drops += 1;
        if self.total_drops == 1 {
            warn!(
                source = self.source,
                total_frames = self.total_frames,
                "MP4 muxer encoder queue full, first frame dropped"
            );
            if let Some(tx) = &self.health_tx {
                emit_health(
                    tx,
                    PipelineHealthEvent::FrameDropRateHigh {
                        source: self.source.to_string(),
                        rate_pct: 100.0 / (self.total_frames + 1) as f64,
                    },
                );
            }
        }
        self.check_drop_rate();
    }

    fn log_totals(&self) {
        if self.total_drops > 0 {
            warn!(
                source = self.source,
                total_frames = self.total_frames,
                total_drops = self.total_drops,
                "MP4 muxer dropped frames during the recording"
            );
        }
    }

    fn check_drop_rate(&mut self) {
        if self.last_check.elapsed() >= Duration::from_secs(5) {
            let total_in_window = self.frames_in_window + self.drops_in_window;
            if total_in_window > 0 {
                let drop_rate = 100.0 * self.drops_in_window as f64 / total_in_window as f64;
                if drop_rate > 5.0 {
                    warn!(
                        frames = self.frames_in_window,
                        drops = self.drops_in_window,
                        drop_rate_pct = format!("{:.1}%", drop_rate),
                        total_frames = self.total_frames,
                        total_drops = self.total_drops,
                        "MP4 muxer frame drop rate exceeds 5% threshold"
                    );
                    if !self.health_emitted {
                        if let Some(tx) = &self.health_tx {
                            emit_health(
                                tx,
                                PipelineHealthEvent::FrameDropRateHigh {
                                    source: self.source.to_string(),
                                    rate_pct: drop_rate,
                                },
                            );
                        }
                        self.health_emitted = true;
                    }
                } else if self.drops_in_window > 0 {
                    warn!(
                        source = self.source,
                        frames = self.frames_in_window,
                        drops = self.drops_in_window,
                        drop_rate_pct = format!("{:.1}%", drop_rate),
                        total_drops = self.total_drops,
                        "MP4 muxer dropped frames"
                    );
                }
            }
            self.drops_in_window = 0;
            self.frames_in_window = 0;
            self.last_check = std::time::Instant::now();
        }
    }
}

#[derive(Clone)]
pub struct NativeCameraFrame {
    pub sample_buf: arc::R<cidre::cm::SampleBuf>,
    pub timestamp: Timestamp,
}

unsafe impl Send for NativeCameraFrame {}
unsafe impl Sync for NativeCameraFrame {}

impl VideoFrame for NativeCameraFrame {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

enum VideoFrameMessage {
    Frame(arc::R<cidre::cm::SampleBuf>, Duration),
    Pause,
    Resume,
}

enum AudioFrameMessage {
    Frame(ffmpeg::frame::Audio, Duration),
}

struct Mp4EncoderState {
    video_tx: SyncSender<Option<VideoFrameMessage>>,
    audio_tx: Option<SyncSender<Option<AudioFrameMessage>>>,
    encoder: Arc<Mutex<cap_enc_avfoundation::MP4Encoder>>,
    encoder_handle: Option<JoinHandle<anyhow::Result<()>>>,
    audio_handle: Option<JoinHandle<anyhow::Result<()>>>,
    video_frame_count: Arc<AtomicU64>,
    video_busy_frame_count: Arc<AtomicU64>,
    audio_frame_count: Arc<AtomicU64>,
    audio_channel_depth: Option<Arc<AtomicUsize>>,
    instant_mode: bool,
}

pub struct AVFoundationMp4Muxer {
    state: Option<Mp4EncoderState>,
    pause_flag: Arc<AtomicBool>,
    frame_drops: FrameDropTracker,
    channel_pressure: Option<ChannelPressureTracker>,
    audio_channel_pressure: Option<ChannelPressureTracker>,
    was_paused: bool,
    fatal_error: SharedFatalError,
    health_tx: SharedHealthSender,
    frame_copier: FrameCopier,
}

#[derive(Default)]
pub struct AVFoundationMp4MuxerConfig {
    pub output_height: Option<u32>,
    pub instant_mode: bool,
    pub ultra_quality: bool,
    pub compatibility_quality: bool,
    pub video_bitrate: Option<u32>,
}

impl Muxer for AVFoundationMp4Muxer {
    type Config = AVFoundationMp4MuxerConfig;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        _tasks: &mut TaskPool,
    ) -> anyhow::Result<Self> {
        let video_config =
            video_config.ok_or_else(|| anyhow!("Invariant: No video source provided"))?;
        let frame_copier = FrameCopier::new(
            screen_capture::capture_queue_depth(video_config.fps()),
            screen_frame_copy_always(),
        );

        check_disk_space_to_start(&output_path)?;

        let buffer_size = get_mp4_muxer_buffer_size(config.instant_mode);
        debug!(
            buffer_size,
            instant_mode = config.instant_mode,
            "MP4 muxer encoder channel buffer size"
        );

        let (video_tx, video_rx) = sync_channel::<Option<VideoFrameMessage>>(buffer_size);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let encoder = if config.instant_mode {
            cap_enc_avfoundation::MP4Encoder::init_instant_mode(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        } else if let Some(video_bitrate) = config.video_bitrate {
            cap_enc_avfoundation::MP4Encoder::init_with_video_bitrate(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
                if config.ultra_quality {
                    cap_enc_avfoundation::BitrateProfile::Ultra
                } else if config.compatibility_quality {
                    cap_enc_avfoundation::BitrateProfile::Compatibility
                } else {
                    cap_enc_avfoundation::BitrateProfile::Balanced
                },
                video_bitrate,
            )
        } else if config.ultra_quality {
            cap_enc_avfoundation::MP4Encoder::init_ultra(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        } else if config.compatibility_quality {
            cap_enc_avfoundation::MP4Encoder::init_compatibility(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        } else {
            cap_enc_avfoundation::MP4Encoder::init(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        }
        .map_err(|e| anyhow!("{e}"))?;

        let encoder = Arc::new(Mutex::new(encoder));
        let encoder_clone = encoder.clone();
        let fatal_error = Arc::new(Mutex::new(None));
        let video_fatal_error = fatal_error.clone();
        let disk_check_path = output_path.clone();
        let health_tx = SharedHealthSender::new();
        let video_health_tx = health_tx.clone();
        let is_instant = config.instant_mode;

        let (channel_pressure, channel_depth) = if is_instant {
            let (tracker, depth) = ChannelPressureTracker::new(buffer_size);
            (Some(tracker), Some(depth))
        } else {
            (None, None)
        };
        let (audio_channel_pressure, audio_channel_depth) = if is_instant && audio_config.is_some()
        {
            let (tracker, depth) = ChannelPressureTracker::new(buffer_size);
            (Some(tracker), Some(depth))
        } else {
            (None, None)
        };

        let video_frame_count = Arc::new(AtomicU64::new(0));
        let video_busy_frame_count = Arc::new(AtomicU64::new(0));
        let audio_frame_count = Arc::new(AtomicU64::new(0));
        let video_count_thread = video_frame_count.clone();
        let video_busy_thread = video_busy_frame_count.clone();

        let encoder_handle = std::thread::Builder::new()
            .name("mp4-video-encoder".to_string())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                boost_encoder_thread_qos();
                if ready_tx.send(Ok(())).is_err() {
                    return Err(anyhow!("Failed to send ready signal - receiver dropped"));
                }

                let mut encoder_busy_count = 0u64;
                let mut disk_monitor = DiskSpaceMonitor::new();

                while let Ok(Some(msg)) = video_rx.recv() {
                    if let Some(ref depth) = channel_depth {
                        ChannelPressureTracker::on_recv(depth);
                    }
                    if fatal_error_message(&video_fatal_error).is_some() {
                        break;
                    }

                    // All modes, not just instant: if the disk fills, the
                    // AVAssetWriter dies asynchronously mid-write and the
                    // non-fragmented output loses its moov (unrecoverable).
                    // Stopping while the writer is alive lets finish() write
                    // the moov and preserves the recording up to this point.
                    // DiskSpaceMonitor carries the platform-wide thresholds
                    // (warn 200MB / stop 50MB) and emits DiskSpaceLow /
                    // DiskSpaceExhausted so the user sees the real cause.
                    if let DiskSpacePollResult::Exhausted { bytes_remaining } =
                        disk_monitor.poll(&disk_check_path, &video_health_tx)
                    {
                        let message = format!(
                            "Disk space exhausted ({}MB left), stopping recording to preserve output",
                            bytes_remaining / (1024 * 1024)
                        );
                        set_fatal_error(&video_fatal_error, message.clone());
                        return Err(anyhow!(message));
                    }

                    match msg {
                        VideoFrameMessage::Frame(sample_buf, timestamp) => {
                            let mut retry_count = 0;
                            const MAX_RETRIES: u32 = 100;

                            loop {
                                let queue_result = {
                                    let mut encoder = match encoder_clone.lock() {
                                        Ok(e) => e,
                                        Err(_) => {
                                            let message = "MP4 encoder mutex poisoned".to_string();
                                            set_fatal_error(&video_fatal_error, message.clone());
                                            return Err(anyhow!(message));
                                        }
                                    };
                                    encoder.queue_video_frame(sample_buf.clone(), timestamp)
                                };

                                match queue_result {
                                    Ok(()) => break,
                                    Err(QueueFrameError::NotReadyForMore) => {
                                        retry_count += 1;
                                        if retry_count >= MAX_RETRIES {
                                            encoder_busy_count += 1;
                                            video_busy_thread.store(
                                                encoder_busy_count,
                                                std::sync::atomic::Ordering::Relaxed,
                                            );
                                            if encoder_busy_count <= 5 || encoder_busy_count.is_multiple_of(100) {
                                                debug!(
                                                    encoder_busy_count,
                                                    "MP4 encoder busy, frame queued after max retries"
                                                );
                                            }
                                            break;
                                        }
                                        std::thread::sleep(Duration::from_micros(500));
                                    }
                                    Err(QueueFrameError::WriterFailed(err)) => {
                                        let total = video_count_thread
                                            .load(std::sync::atomic::Ordering::Relaxed);
                                        let message = format!(
                                            "Failed to encode video frame: WriterFailed/{err:?} \
                                             (frame #{total}, ts={timestamp:?})"
                                        );
                                        set_fatal_error(&video_fatal_error, message.clone());
                                        return Err(anyhow!(message));
                                    }
                                    Err(QueueFrameError::Failed) => {
                                        let total = video_count_thread
                                            .load(std::sync::atomic::Ordering::Relaxed);
                                        let message = format!(
                                            "Failed to encode video frame: Failed \
                                             (frame #{total}, ts={timestamp:?})"
                                        );
                                        set_fatal_error(&video_fatal_error, message.clone());
                                        return Err(anyhow!(message));
                                    }
                                    Err(QueueFrameError::Finished) => return Ok(()),
                                    Err(e) => {
                                        warn!("Failed to encode video frame: {e}");
                                        break;
                                    }
                                }
                            }

                            video_count_thread.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        VideoFrameMessage::Pause => {
                            match encoder_clone.lock() {
                                Ok(mut encoder) => encoder.pause(),
                                Err(_) => {
                                    let message = "MP4 encoder mutex poisoned".to_string();
                                    set_fatal_error(&video_fatal_error, message.clone());
                                    return Err(anyhow!(message));
                                }
                            }
                        }
                        VideoFrameMessage::Resume => {
                            match encoder_clone.lock() {
                                Ok(mut encoder) => encoder.resume(),
                                Err(_) => {
                                    let message = "MP4 encoder mutex poisoned".to_string();
                                    set_fatal_error(&video_fatal_error, message.clone());
                                    return Err(anyhow!(message));
                                }
                            }
                        }
                    }
                }

                let total_frames = video_count_thread.load(std::sync::atomic::Ordering::Relaxed);
                if total_frames > 0 {
                    debug!(
                        total_frames,
                        encoder_busy_count,
                        busy_pct = format!("{:.1}%", 100.0 * encoder_busy_count as f64 / total_frames as f64),
                        "MP4 video encoder timing summary"
                    );
                }

                Ok(())
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("MP4 encoder thread ended unexpectedly"))??;

        let (audio_tx, audio_handle) = if audio_config.is_some() {
            let (audio_tx, audio_rx) = sync_channel::<Option<AudioFrameMessage>>(buffer_size);
            let encoder_clone = encoder.clone();
            let audio_fatal_error = fatal_error.clone();
            let (audio_ready_tx, audio_ready_rx) = sync_channel::<anyhow::Result<()>>(1);
            let audio_count_thread = audio_frame_count.clone();
            let audio_channel_depth_thread = audio_channel_depth.clone();

            let audio_handle = std::thread::Builder::new()
                .name("mp4-audio-encoder".to_string())
                .spawn(move || {
                    #[cfg(target_os = "macos")]
                    boost_encoder_thread_qos();
                    if audio_ready_tx.send(Ok(())).is_err() {
                        return Err(anyhow!("Failed to send audio ready signal"));
                    }

                    let mut encoder_busy_count = 0u64;

                    while let Ok(Some(msg)) = audio_rx.recv() {
                        if let Some(ref depth) = audio_channel_depth_thread {
                            ChannelPressureTracker::on_recv(depth);
                        }
                        if fatal_error_message(&audio_fatal_error).is_some() {
                            break;
                        }

                        match msg {
                            AudioFrameMessage::Frame(frame, timestamp) => {
                                let mut retry_count = 0;
                                const MAX_RETRIES: u32 = 50;

                                loop {
                                    let queue_result = {
                                        let mut encoder = match encoder_clone.lock() {
                                            Ok(e) => e,
                                            Err(_) => {
                                                let message =
                                                    "MP4 audio encoder mutex poisoned".to_string();
                                                set_fatal_error(
                                                    &audio_fatal_error,
                                                    message.clone(),
                                                );
                                                return Err(anyhow!(message));
                                            }
                                        };
                                        encoder.queue_audio_frame(&frame, timestamp)
                                    };

                                    match queue_result {
                                        Ok(()) => break,
                                        Err(QueueFrameError::NotReadyForMore) => {
                                            retry_count += 1;
                                            if retry_count >= MAX_RETRIES {
                                                encoder_busy_count += 1;
                                                break;
                                            }
                                            std::thread::sleep(Duration::from_micros(500));
                                        }
                                        Err(QueueFrameError::WriterFailed(err)) => {
                                            let total = audio_count_thread
                                                .load(std::sync::atomic::Ordering::Relaxed);
                                            let message = format!(
                                                "Failed to encode audio frame: WriterFailed/{err:?} \
                                                 (frame #{total}, ts={timestamp:?})"
                                            );
                                            set_fatal_error(&audio_fatal_error, message.clone());
                                            return Err(anyhow!(message));
                                        }
                                        Err(QueueFrameError::Failed) => {
                                            let total = audio_count_thread
                                                .load(std::sync::atomic::Ordering::Relaxed);
                                            let message = format!(
                                                "Failed to encode audio frame: Failed \
                                                 (frame #{total}, ts={timestamp:?})"
                                            );
                                            set_fatal_error(&audio_fatal_error, message.clone());
                                            return Err(anyhow!(message));
                                        }
                                        Err(QueueFrameError::Finished) => return Ok(()),
                                        Err(e) => {
                                            warn!("Failed to encode audio frame: {e}");
                                            break;
                                        }
                                    }
                                }

                                audio_count_thread
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }

                    let total_frames =
                        audio_count_thread.load(std::sync::atomic::Ordering::Relaxed);
                    if total_frames > 0 {
                        debug!(
                            total_frames,
                            encoder_busy_count, "MP4 audio encoder summary"
                        );
                    }

                    Ok(())
                })?;

            audio_ready_rx
                .recv()
                .map_err(|_| anyhow!("MP4 audio encoder thread ended unexpectedly"))??;

            (Some(audio_tx), Some(audio_handle))
        } else {
            (None, None)
        };

        info!(
            path = %output_path.display(),
            "Started non-blocking MP4 encoder"
        );

        Ok(Self {
            state: Some(Mp4EncoderState {
                video_tx,
                audio_tx,
                encoder,
                encoder_handle: Some(encoder_handle),
                audio_handle,
                video_frame_count,
                video_busy_frame_count,
                audio_frame_count,
                audio_channel_depth,
                instant_mode: is_instant,
            }),
            pause_flag,
            frame_drops: FrameDropTracker::new(None, "muxer:macos-mp4"),
            channel_pressure,
            audio_channel_pressure,
            was_paused: false,
            frame_copier,
            fatal_error,
            health_tx,
        })
    }

    fn stop(&mut self) {
        if let Some(state) = &self.state {
            if let Err(e) = state.video_tx.send(None) {
                trace!("MP4 encoder video channel already closed during stop: {e}");
            }
            if let Some(audio_tx) = &state.audio_tx
                && let Err(e) = audio_tx.send(None)
            {
                trace!("MP4 encoder audio channel already closed during stop: {e}");
            }
        }
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health_tx.set(tx.clone());
        self.frame_drops.health_tx = Some(tx);
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        let mut finish_error: Option<anyhow::Error> = None;
        self.frame_drops.log_totals();
        self.frame_copier.log_totals();

        if let Some(mut state) = self.state.take() {
            if let Err(e) = state.video_tx.send(None) {
                trace!("MP4 encoder video channel already closed during finish: {e}");
            }
            if let Some(audio_tx) = &state.audio_tx
                && let Err(e) = audio_tx.send(None)
            {
                trace!("MP4 encoder audio channel already closed during finish: {e}");
            }

            let mut video_thread_timed_out = false;
            let mut audio_thread_timed_out = false;
            let mut pending_audio_frames_at_timeout = None;

            if let Some(handle) = state.encoder_handle.take()
                && let Err(e) =
                    wait_for_worker(handle, Duration::from_secs(8), "MP4 encoder video thread")
            {
                warn!("{e:#}");
                video_thread_timed_out = true;
                if finish_error.is_none() {
                    finish_error = Some(e);
                }
            }

            if let Some(handle) = state.audio_handle.take() {
                let audio_finish_timeout = get_mp4_audio_finish_timeout(state.instant_mode);
                match wait_for_blocking_thread_finish(
                    handle,
                    audio_finish_timeout,
                    "MP4 audio encoder thread",
                ) {
                    BlockingThreadFinish::Clean => {}
                    BlockingThreadFinish::Failed(error) => {
                        warn!("{error:#}");
                        if finish_error.is_none() {
                            finish_error = Some(error);
                        }
                    }
                    BlockingThreadFinish::TimedOut(error) => {
                        pending_audio_frames_at_timeout = state
                            .audio_channel_depth
                            .as_ref()
                            .map(|depth| depth.load(std::sync::atomic::Ordering::Relaxed));
                        warn!(
                            audio_finish_timeout_ms = audio_finish_timeout.as_millis() as u64,
                            instant_mode = state.instant_mode,
                            pending_audio_frames_at_timeout = ?pending_audio_frames_at_timeout,
                            "{error:#}; finalizing MP4 to preserve the recording, tail audio may be truncated"
                        );
                        audio_thread_timed_out = true;
                    }
                }
            }

            let video_frames = state
                .video_frame_count
                .load(std::sync::atomic::Ordering::Relaxed);
            let video_frames_dropped_busy = state
                .video_busy_frame_count
                .load(std::sync::atomic::Ordering::Relaxed);
            let audio_frames = state
                .audio_frame_count
                .load(std::sync::atomic::Ordering::Relaxed);
            info!(
                video_frames,
                video_frames_dropped_busy,
                audio_frames,
                video_thread_timed_out,
                audio_thread_timed_out,
                pending_audio_frames_at_timeout = ?pending_audio_frames_at_timeout,
                "MP4 encoder finish frame counts"
            );

            if audio_thread_timed_out {
                warn!(
                    audio_frames,
                    instant_mode = state.instant_mode,
                    pending_audio_frames_at_timeout = ?pending_audio_frames_at_timeout,
                    "MP4 encoder finalized after audio worker timeout; recording preserved, tail audio may be truncated"
                );
            }

            match state.encoder.lock() {
                Ok(mut encoder) => {
                    if let Err(e) = encoder.finish(Some(timestamp)) {
                        if matches!(e, cap_enc_avfoundation::FinishError::NoFrames) {
                            warn!(
                                video_frames,
                                video_frames_dropped_busy,
                                audio_frames,
                                "MP4 encoder wrote no video frames; the output is empty"
                            );
                            if finish_error.is_none() {
                                finish_error = Some(anyhow::Error::new(NoVideoFramesCaptured));
                            }
                        } else if video_thread_timed_out && video_frames > 0 {
                            warn!(
                                video_frames,
                                "Best-effort encoder finalize failed after thread timeout, \
                                 partial output may still be usable: {e}"
                            );
                        } else {
                            let err = anyhow!("Failed to finish MP4 encoder: {e}");
                            // Uploaded logs keep warnings but not the info line
                            // above, and these counts tell a capture that
                            // delivered nothing from an encoder that took nothing.
                            warn!(
                                video_frames,
                                video_frames_dropped_busy, audio_frames, "{err:#}"
                            );
                            if finish_error.is_none() {
                                finish_error = Some(err);
                            }
                        }
                    }
                }
                Err(_) => {
                    let err = anyhow!("MP4 encoder mutex poisoned during finish");
                    error!("{err:#}");
                    if finish_error.is_none() {
                        finish_error = Some(err);
                    }
                }
            }
        }

        if finish_error.is_none()
            && let Some(message) = fatal_error_message(&self.fatal_error)
        {
            finish_error = Some(anyhow!(message));
        }

        if let Some(err) = finish_error {
            return Err(err);
        }

        Ok(Ok(()))
    }
}

/// AVAssetWriter keeps appended frames until it has encoded and written
/// them, which periodically takes up to a second and longer under CPU load.
/// ScreenCaptureKit gives each stream only a few surfaces and delivers
/// nothing while the app holds all of them, so the recorded screen froze
/// for as long as the writer lagged. Once this process holds all but
/// [`FREE_CAPTURE_SURFACES`] of them, the writer gets a copy from a pool this
/// process owns and the capture surface goes straight back. Below that, the
/// writer gets the capture frame itself and no copy is made.
struct FrameCopier {
    max_held: usize,
    known_surfaces: usize,
    capture_surfaces: Vec<arc::R<cidre::io::Surf>>,
    pool: Option<FrameCopyPool>,
    counts: FrameCopyCounts,
}

struct FrameCopyPool {
    size: (usize, usize),
    scaler: Option<screen_capture::FrameScaler>,
    set_up_at: std::time::Instant,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct FrameCopyCounts {
    passed_through: u64,
    copied: u64,
    copy_failed: u64,
}

/// Capture surfaces left free for ScreenCaptureKit before frames are copied.
const FREE_CAPTURE_SURFACES: usize = 2;

/// How long frames go out uncopied before a failed copier setup is retried.
const FRAME_COPIER_RETRY: Duration = Duration::from_secs(1);

/// `CAP_SCREEN_FRAME_COPY=always` copies every frame, as before the copy
/// became adaptive.
fn screen_frame_copy_always() -> bool {
    std::env::var("CAP_SCREEN_FRAME_COPY").is_ok_and(|value| value == "always")
}

impl FrameCopier {
    fn new(capture_queue_depth: usize, always_copy: bool) -> Self {
        let max_held = if always_copy {
            0
        } else {
            capture_queue_depth.saturating_sub(FREE_CAPTURE_SURFACES)
        };
        debug!(
            capture_queue_depth,
            max_held, always_copy, "Screen frame copier set up"
        );
        Self {
            max_held,
            known_surfaces: capture_queue_depth,
            capture_surfaces: Vec::with_capacity(capture_queue_depth + 1),
            pool: None,
            counts: FrameCopyCounts::default(),
        }
    }

    /// The frame for the writer: the capture frame itself while
    /// ScreenCaptureKit keeps enough free surfaces, otherwise a copy, or the
    /// capture frame if it cannot be copied.
    fn prepare(
        &mut self,
        sample_buf: arc::R<cidre::cm::SampleBuf>,
    ) -> arc::R<cidre::cm::SampleBuf> {
        let Some(image) = sample_buf.image_buf() else {
            return sample_buf;
        };
        let size = (image.width(), image.height());
        let surface = image.io_surf().map(|surface| surface.retained());

        if let Some(surface) = surface
            && self.held_with(surface) <= self.max_held
        {
            self.counts.passed_through += 1;
            return sample_buf;
        }

        match self.copy(size, &sample_buf) {
            Some(copy) => {
                self.counts.copied += 1;
                copy
            }
            None => {
                self.counts.copy_failed += 1;
                sample_buf
            }
        }
    }

    /// Surfaces of frames seen here that this process still uses, counting
    /// `surface`.
    ///
    /// ScreenCaptureKit reuses a surface only once no pixel buffer in this
    /// process wraps it, which is what the IOSurface use count tracks: frames
    /// queued for or inside the writer keep it above zero, and it drops when
    /// the writer releases a frame or a full queue drops one. Holding the
    /// `IOSurfaceRef` alone leaves the use count and the stream alone
    /// (measured: frames held 500 ms at 30 fps with a queue depth of 5
    /// throttle delivery to 10 fps, surface refs held as long keep 30 fps).
    ///
    /// Idle surfaces stay known, up to the queue depth, so a surface that
    /// ScreenCaptureKit refilled for a frame still waiting in the channel
    /// before the muxer counts as held too.
    fn held_with(&mut self, surface: arc::R<cidre::io::Surf>) -> usize {
        let id = surface.id();
        self.capture_surfaces.retain(|known| known.id() != id);
        self.capture_surfaces.push(surface);
        while self.capture_surfaces.len() > self.known_surfaces {
            let Some(idle) = self
                .capture_surfaces
                .iter()
                .position(|known| known.use_count() == 0)
            else {
                break;
            };
            self.capture_surfaces.remove(idle);
        }
        self.capture_surfaces
            .iter()
            .filter(|known| known.use_count() > 0)
            .count()
    }

    fn copy(
        &mut self,
        size: (usize, usize),
        sample_buf: &cidre::cm::SampleBuf,
    ) -> Option<arc::R<cidre::cm::SampleBuf>> {
        let set_up = self.pool.as_ref().is_none_or(|pool| {
            pool.size != size
                || (pool.scaler.is_none() && pool.set_up_at.elapsed() >= FRAME_COPIER_RETRY)
        });
        if set_up {
            let scaler = screen_capture::FrameScaler::copier(size.0, size.1);
            if scaler.is_none() {
                warn!(
                    width = size.0,
                    height = size.1,
                    "Could not set up the screen frame copy; recording capture frames directly"
                );
            }
            self.pool = Some(FrameCopyPool {
                size,
                scaler,
                set_up_at: std::time::Instant::now(),
            });
        }
        self.pool
            .as_ref()
            .and_then(|pool| pool.scaler.as_ref())
            .and_then(|scaler| scaler.scale_frame(sample_buf))
    }

    fn log_totals(&self) {
        let FrameCopyCounts {
            passed_through,
            copied,
            copy_failed,
        } = self.counts;
        info!(
            passed_through,
            copied,
            copy_failed,
            max_held = self.max_held,
            "Screen frames handed to the writer"
        );
    }
}

impl VideoMuxer for AVFoundationMp4Muxer {
    type VideoFrame = screen_capture::VideoFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        if let Some(message) = fatal_error_message(&self.fatal_error) {
            return Err(anyhow!(message));
        }

        let is_paused = self.pause_flag.load(std::sync::atomic::Ordering::Relaxed);

        if let Some(state) = &self.state {
            if is_paused && !self.was_paused {
                let _ = state.video_tx.try_send(Some(VideoFrameMessage::Pause));
                self.was_paused = true;
                return Ok(());
            } else if !is_paused && self.was_paused {
                let _ = state.video_tx.try_send(Some(VideoFrameMessage::Resume));
                self.was_paused = false;
            }

            if is_paused {
                return Ok(());
            }

            if let Some(ref mut pressure) = self.channel_pressure {
                pressure.on_send();
            }

            let sample_buf = self.frame_copier.prepare(frame.sample_buf);
            let send_result = state
                .video_tx
                .try_send(Some(VideoFrameMessage::Frame(sample_buf, timestamp)));

            match send_result {
                Ok(()) => {
                    self.frame_drops.record_frame();
                }
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    if let Some(ref pressure) = self.channel_pressure {
                        pressure.on_send_failed();
                    }
                    self.frame_drops.record_drop();
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    if let Some(ref pressure) = self.channel_pressure {
                        pressure.on_send_failed();
                    }
                    trace!("MP4 encoder video channel disconnected");
                }
            }
        }

        Ok(())
    }
}

impl AudioMuxer for AVFoundationMp4Muxer {
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()> {
        if let Some(message) = fatal_error_message(&self.fatal_error) {
            return Err(anyhow!(message));
        }

        if let Some(state) = &self.state
            && let Some(audio_tx) = &state.audio_tx
        {
            let owned_frame = {
                let mut new_frame = ffmpeg::frame::Audio::new(
                    frame.inner.format(),
                    frame.inner.samples(),
                    frame.inner.channel_layout(),
                );
                new_frame.clone_from(&frame.inner);
                new_frame
            };

            if let Some(ref mut pressure) = self.audio_channel_pressure {
                pressure.on_send();
            }

            match audio_tx.try_send(Some(AudioFrameMessage::Frame(owned_frame, timestamp))) {
                Ok(()) => {}
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    if let Some(ref pressure) = self.audio_channel_pressure {
                        pressure.on_send_failed();
                    }
                    trace!("MP4 audio encoder buffer full, dropping frame");
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    if let Some(ref pressure) = self.audio_channel_pressure {
                        pressure.on_send_failed();
                    }
                    trace!("MP4 audio encoder channel disconnected");
                }
            }
        }

        Ok(())
    }
}

enum CameraFrameMessage {
    Frame(arc::R<cidre::cm::SampleBuf>, Duration),
    Pause,
    Resume,
}

struct CameraEncoderState {
    video_tx: SyncSender<Option<CameraFrameMessage>>,
    audio_tx: Option<SyncSender<Option<AudioFrameMessage>>>,
    encoder: Arc<Mutex<cap_enc_avfoundation::MP4Encoder>>,
    encoder_handle: Option<JoinHandle<anyhow::Result<()>>>,
    audio_handle: Option<JoinHandle<anyhow::Result<()>>>,
    audio_channel_depth: Option<Arc<AtomicUsize>>,
    instant_mode: bool,
}

pub struct AVFoundationCameraMuxer {
    state: Option<CameraEncoderState>,
    pause_flag: Arc<AtomicBool>,
    frame_drops: FrameDropTracker,
    audio_channel_pressure: Option<ChannelPressureTracker>,
    was_paused: bool,
    fatal_error: SharedFatalError,
    health_tx: SharedHealthSender,
}

#[derive(Default)]
pub struct AVFoundationCameraMuxerConfig {
    pub output_height: Option<u32>,
    pub instant_mode: bool,
    pub compatibility_quality: bool,
}

impl Muxer for AVFoundationCameraMuxer {
    type Config = AVFoundationCameraMuxerConfig;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        _tasks: &mut TaskPool,
    ) -> anyhow::Result<Self> {
        let video_config =
            video_config.ok_or_else(|| anyhow!("Invariant: No video source provided"))?;

        check_disk_space_to_start(&output_path)?;

        let is_instant = config.instant_mode;
        let buffer_size = get_mp4_muxer_buffer_size(is_instant);
        debug!(
            buffer_size,
            instant_mode = is_instant,
            "Camera MP4 muxer encoder channel buffer size"
        );

        let (video_tx, video_rx) = sync_channel::<Option<CameraFrameMessage>>(buffer_size);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let encoder = if is_instant {
            cap_enc_avfoundation::MP4Encoder::init_instant_mode(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        } else if config.compatibility_quality {
            cap_enc_avfoundation::MP4Encoder::init_compatibility(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        } else {
            cap_enc_avfoundation::MP4Encoder::init(
                output_path.clone(),
                video_config,
                audio_config,
                config.output_height,
            )
        }
        .map_err(|e| anyhow!("{e}"))?;

        let encoder = Arc::new(Mutex::new(encoder));
        let encoder_clone = encoder.clone();
        let fatal_error = Arc::new(Mutex::new(None));
        let video_fatal_error = fatal_error.clone();
        let disk_check_path = output_path.clone();
        let health_tx = SharedHealthSender::new();
        let video_health_tx = health_tx.clone();

        let encoder_handle = std::thread::Builder::new()
            .name("mp4-camera-encoder".to_string())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                boost_encoder_thread_qos();
                if ready_tx.send(Ok(())).is_err() {
                    return Err(anyhow!("Failed to send ready signal - receiver dropped"));
                }

                let mut total_frames = 0u64;
                let mut encoder_busy_count = 0u64;
                let mut disk_monitor = DiskSpaceMonitor::new();

                while let Ok(Some(msg)) = video_rx.recv() {
                    if fatal_error_message(&video_fatal_error).is_some() {
                        break;
                    }

                    // Same rationale as the screen writer above: stop while
                    // the AVAssetWriter is still alive so the camera file
                    // keeps its moov instead of dying on a failed async write
                    // (finish() runs because the thread exits cleanly with an
                    // error rather than timing out).
                    if let DiskSpacePollResult::Exhausted { bytes_remaining } =
                        disk_monitor.poll(&disk_check_path, &video_health_tx)
                    {
                        let message = format!(
                            "Disk space exhausted ({}MB left), stopping camera recording to preserve output",
                            bytes_remaining / (1024 * 1024)
                        );
                        set_fatal_error(&video_fatal_error, message.clone());
                        return Err(anyhow!(message));
                    }

                    match msg {
                        CameraFrameMessage::Frame(sample_buf, timestamp) => {
                            let mut retry_count = 0;
                            const MAX_RETRIES: u32 = 100;

                            loop {
                                let queue_result = {
                                    let mut encoder = match encoder_clone.lock() {
                                        Ok(e) => e,
                                        Err(_) => {
                                            let message =
                                                "Camera MP4 encoder mutex poisoned".to_string();
                                            set_fatal_error(&video_fatal_error, message.clone());
                                            return Err(anyhow!(message));
                                        }
                                    };
                                    encoder.queue_video_frame(sample_buf.clone(), timestamp)
                                };

                                match queue_result {
                                    Ok(()) => break,
                                    Err(QueueFrameError::NotReadyForMore) => {
                                        retry_count += 1;
                                        if retry_count >= MAX_RETRIES {
                                            encoder_busy_count += 1;
                                            if encoder_busy_count <= 5 || encoder_busy_count.is_multiple_of(100) {
                                                debug!(
                                                    encoder_busy_count,
                                                    "Camera MP4 encoder busy, frame queued after max retries"
                                                );
                                            }
                                            break;
                                        }
                                        std::thread::sleep(Duration::from_micros(500));
                                    }
                                    Err(QueueFrameError::WriterFailed(err)) => {
                                        let message = format!(
                                            "Failed to encode camera frame: WriterFailed/{err:?}"
                                        );
                                        set_fatal_error(&video_fatal_error, message.clone());
                                        return Err(anyhow!(message));
                                    }
                                    Err(QueueFrameError::Failed) => {
                                        let message = "Failed to encode camera frame: Failed".to_string();
                                        set_fatal_error(&video_fatal_error, message.clone());
                                        return Err(anyhow!(message));
                                    }
                                    Err(QueueFrameError::Finished) => return Ok(()),
                                    Err(e) => {
                                        warn!("Failed to encode camera frame: {e}");
                                        break;
                                    }
                                }
                            }

                            total_frames += 1;
                        }
                        CameraFrameMessage::Pause => {
                            match encoder_clone.lock() {
                                Ok(mut encoder) => encoder.pause(),
                                Err(_) => {
                                    let message = "Camera MP4 encoder mutex poisoned".to_string();
                                    set_fatal_error(&video_fatal_error, message.clone());
                                    return Err(anyhow!(message));
                                }
                            }
                        }
                        CameraFrameMessage::Resume => {
                            match encoder_clone.lock() {
                                Ok(mut encoder) => encoder.resume(),
                                Err(_) => {
                                    let message = "Camera MP4 encoder mutex poisoned".to_string();
                                    set_fatal_error(&video_fatal_error, message.clone());
                                    return Err(anyhow!(message));
                                }
                            }
                        }
                    }
                }

                if total_frames > 0 {
                    debug!(
                        total_frames,
                        encoder_busy_count,
                        busy_pct = format!("{:.1}%", 100.0 * encoder_busy_count as f64 / total_frames as f64),
                        "Camera MP4 encoder timing summary"
                    );
                }

                Ok(())
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("Camera MP4 encoder thread ended unexpectedly"))??;

        let (audio_channel_pressure, audio_channel_depth) = if is_instant && audio_config.is_some()
        {
            let (tracker, depth) = ChannelPressureTracker::new(buffer_size);
            (Some(tracker), Some(depth))
        } else {
            (None, None)
        };

        let (audio_tx, audio_handle) = if audio_config.is_some() {
            let (audio_tx, audio_rx) = sync_channel::<Option<AudioFrameMessage>>(buffer_size);
            let encoder_clone = encoder.clone();
            let audio_fatal_error = fatal_error.clone();
            let (audio_ready_tx, audio_ready_rx) = sync_channel::<anyhow::Result<()>>(1);
            let audio_channel_depth_thread = audio_channel_depth.clone();

            let audio_handle = std::thread::Builder::new()
                .name("mp4-camera-audio-encoder".to_string())
                .spawn(move || {
                    #[cfg(target_os = "macos")]
                    boost_encoder_thread_qos();
                    if audio_ready_tx.send(Ok(())).is_err() {
                        return Err(anyhow!("Failed to send camera audio ready signal"));
                    }

                    let mut total_frames = 0u64;
                    let mut encoder_busy_count = 0u64;

                    while let Ok(Some(msg)) = audio_rx.recv() {
                        if let Some(ref depth) = audio_channel_depth_thread {
                            ChannelPressureTracker::on_recv(depth);
                        }
                        if fatal_error_message(&audio_fatal_error).is_some() {
                            break;
                        }

                        match msg {
                            AudioFrameMessage::Frame(frame, timestamp) => {
                                let mut retry_count = 0;
                                const MAX_RETRIES: u32 = 50;

                                loop {
                                    let queue_result = {
                                        let mut encoder = match encoder_clone.lock() {
                                            Ok(e) => e,
                                            Err(_) => {
                                                let message = "Camera MP4 audio encoder mutex poisoned".to_string();
                                                set_fatal_error(&audio_fatal_error, message.clone());
                                                return Err(anyhow!(message));
                                            }
                                        };
                                        encoder.queue_audio_frame(&frame, timestamp)
                                    };

                                    match queue_result {
                                        Ok(()) => break,
                                        Err(QueueFrameError::NotReadyForMore) => {
                                            retry_count += 1;
                                            if retry_count >= MAX_RETRIES {
                                                encoder_busy_count += 1;
                                                break;
                                            }
                                            std::thread::sleep(Duration::from_micros(500));
                                        }
                                        Err(QueueFrameError::WriterFailed(err)) => {
                                            let message = format!(
                                                "Failed to encode camera audio frame: WriterFailed/{err:?} \
                                                 (frame #{total_frames}, ts={timestamp:?})"
                                            );
                                            set_fatal_error(&audio_fatal_error, message.clone());
                                            return Err(anyhow!(message));
                                        }
                                        Err(QueueFrameError::Failed) => {
                                            let message = format!(
                                                "Failed to encode camera audio frame: Failed \
                                                 (frame #{total_frames}, ts={timestamp:?})"
                                            );
                                            set_fatal_error(&audio_fatal_error, message.clone());
                                            return Err(anyhow!(message));
                                        }
                                        Err(QueueFrameError::Finished) => return Ok(()),
                                        Err(e) => {
                                            warn!("Failed to encode camera audio frame: {e}");
                                            break;
                                        }
                                    }
                                }

                                total_frames += 1;
                            }
                        }
                    }

                    if total_frames > 0 {
                        debug!(
                            total_frames,
                            encoder_busy_count, "Camera MP4 audio encoder summary"
                        );
                    }

                    Ok(())
                })?;

            audio_ready_rx
                .recv()
                .map_err(|_| anyhow!("Camera MP4 audio encoder thread ended unexpectedly"))??;

            (Some(audio_tx), Some(audio_handle))
        } else {
            (None, None)
        };

        info!(
            path = %output_path.display(),
            "Started non-blocking camera MP4 encoder"
        );

        Ok(Self {
            state: Some(CameraEncoderState {
                video_tx,
                audio_tx,
                encoder,
                encoder_handle: Some(encoder_handle),
                audio_handle,
                audio_channel_depth,
                instant_mode: is_instant,
            }),
            pause_flag,
            frame_drops: FrameDropTracker::new(None, "muxer:macos-mp4-camera"),
            audio_channel_pressure,
            was_paused: false,
            fatal_error,
            health_tx,
        })
    }

    fn stop(&mut self) {
        if let Some(state) = &self.state {
            if let Err(e) = state.video_tx.send(None) {
                trace!("Camera MP4 encoder channel already closed during stop: {e}");
            }
            if let Some(audio_tx) = &state.audio_tx
                && let Err(e) = audio_tx.send(None)
            {
                trace!("Camera MP4 audio encoder channel already closed during stop: {e}");
            }
        }
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health_tx.set(tx.clone());
        self.frame_drops.health_tx = Some(tx);
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        let mut finish_error: Option<anyhow::Error> = None;
        self.frame_drops.log_totals();

        if let Some(mut state) = self.state.take() {
            if let Err(e) = state.video_tx.send(None) {
                trace!("Camera MP4 encoder channel already closed during finish: {e}");
            }
            if let Some(audio_tx) = &state.audio_tx
                && let Err(e) = audio_tx.send(None)
            {
                trace!("Camera MP4 audio encoder channel already closed during finish: {e}");
            }

            let mut can_finish_encoder = true;

            if let Some(handle) = state.encoder_handle.take() {
                match wait_for_blocking_thread_finish(
                    handle,
                    Duration::from_secs(5),
                    "Camera MP4 encoder thread",
                ) {
                    BlockingThreadFinish::Clean => {}
                    // The thread exited with an error: the encoder mutex is
                    // free, so fall through to encoder.finish() below. When
                    // the writer is still alive (disk-exhaustion stop, mutex
                    // poison) finalizing is what preserves the moov —
                    // skipping it here used to leave camera.mp4 headerless
                    // on every encoder thread error. When the writer itself
                    // died (WriterFailed) finish_writing cannot salvage the
                    // file, but the attempt is harmless and surfaces the
                    // writer's NSError.
                    BlockingThreadFinish::Failed(error) => {
                        warn!("{error:#}");
                        if finish_error.is_none() {
                            finish_error = Some(error);
                        }
                    }
                    // The thread is still alive and may hold the encoder
                    // mutex; locking it for finish() could block forever.
                    BlockingThreadFinish::TimedOut(error) => {
                        warn!("{error:#}");
                        can_finish_encoder = false;
                        if finish_error.is_none() {
                            finish_error = Some(error);
                        }
                    }
                }
            }

            if let Some(handle) = state.audio_handle.take() {
                let audio_finish_timeout = get_mp4_audio_finish_timeout(state.instant_mode);
                match wait_for_blocking_thread_finish(
                    handle,
                    audio_finish_timeout,
                    "Camera MP4 audio encoder thread",
                ) {
                    BlockingThreadFinish::Clean => {}
                    BlockingThreadFinish::Failed(error) => {
                        warn!("{error:#}");
                        if finish_error.is_none() {
                            finish_error = Some(error);
                        }
                    }
                    BlockingThreadFinish::TimedOut(error) => {
                        let pending_audio_frames_at_timeout = state
                            .audio_channel_depth
                            .as_ref()
                            .map(|depth| depth.load(std::sync::atomic::Ordering::Relaxed));
                        warn!(
                            audio_finish_timeout_ms = audio_finish_timeout.as_millis() as u64,
                            instant_mode = state.instant_mode,
                            pending_audio_frames_at_timeout = ?pending_audio_frames_at_timeout,
                            "{error:#}; finalizing camera MP4 to preserve the recording, tail audio may be truncated"
                        );
                    }
                }
            }

            if can_finish_encoder {
                match state.encoder.lock() {
                    Ok(mut encoder) => {
                        if let Err(e) = encoder.finish(Some(timestamp)) {
                            let err = if matches!(e, cap_enc_avfoundation::FinishError::NoFrames) {
                                anyhow::Error::new(NoVideoFramesCaptured)
                                    .context("Camera MP4 encoder wrote no video frames")
                            } else {
                                anyhow!("Failed to finish camera MP4 encoder: {e}")
                            };
                            warn!("{err:#}");
                            if finish_error.is_none() {
                                finish_error = Some(err);
                            }
                        }
                    }
                    Err(_) => {
                        let err = anyhow!("Camera MP4 encoder mutex poisoned during finish");
                        error!("{err:#}");
                        if finish_error.is_none() {
                            finish_error = Some(err);
                        }
                    }
                }
            }
        }

        if finish_error.is_none()
            && let Some(message) = fatal_error_message(&self.fatal_error)
        {
            finish_error = Some(anyhow!(message));
        }

        if let Some(err) = finish_error {
            return Err(err);
        }

        Ok(Ok(()))
    }
}

impl VideoMuxer for AVFoundationCameraMuxer {
    type VideoFrame = NativeCameraFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        if let Some(message) = fatal_error_message(&self.fatal_error) {
            return Err(anyhow!(message));
        }

        let is_paused = self.pause_flag.load(std::sync::atomic::Ordering::Relaxed);

        if let Some(state) = &self.state {
            if is_paused && !self.was_paused {
                let _ = state.video_tx.try_send(Some(CameraFrameMessage::Pause));
                self.was_paused = true;
                return Ok(());
            } else if !is_paused && self.was_paused {
                let _ = state.video_tx.try_send(Some(CameraFrameMessage::Resume));
                self.was_paused = false;
            }

            if is_paused {
                return Ok(());
            }

            match state
                .video_tx
                .try_send(Some(CameraFrameMessage::Frame(frame.sample_buf, timestamp)))
            {
                Ok(()) => {
                    self.frame_drops.record_frame();
                }
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    self.frame_drops.record_drop();
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    trace!("Camera MP4 encoder channel disconnected");
                }
            }
        }

        Ok(())
    }
}

impl AudioMuxer for AVFoundationCameraMuxer {
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()> {
        if let Some(message) = fatal_error_message(&self.fatal_error) {
            return Err(anyhow!(message));
        }

        if let Some(state) = &self.state
            && let Some(audio_tx) = &state.audio_tx
        {
            let owned_frame = {
                let mut new_frame = ffmpeg::frame::Audio::new(
                    frame.inner.format(),
                    frame.inner.samples(),
                    frame.inner.channel_layout(),
                );
                new_frame.clone_from(&frame.inner);
                new_frame
            };

            if let Some(ref mut pressure) = self.audio_channel_pressure {
                pressure.on_send();
            }

            match audio_tx.try_send(Some(AudioFrameMessage::Frame(owned_frame, timestamp))) {
                Ok(()) => {}
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    if let Some(ref pressure) = self.audio_channel_pressure {
                        pressure.on_send_failed();
                    }
                    trace!("Camera MP4 audio encoder buffer full, dropping frame");
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    if let Some(ref pressure) = self.audio_channel_pressure {
                        pressure.on_send_failed();
                    }
                    trace!("Camera MP4 audio encoder channel disconnected");
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_frame(width: usize, height: usize, index: i64) -> arc::R<cidre::cm::SampleBuf> {
        use cidre::{cm, cv};
        let buf = cv::PixelBuf::new(width, height, cv::PixelFormat::_420V, None).unwrap();
        let desc = cm::VideoFormatDesc::with_image_buf(&buf).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::new(index, 30),
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(&buf, true, None, std::ptr::null(), &desc, &timing).unwrap()
    }

    fn assert_copied(from: &cidre::cm::SampleBuf, to: &cidre::cm::SampleBuf, copied: bool) {
        let (from, to) = (from.image_buf().unwrap(), to.image_buf().unwrap());
        assert_eq!(!std::ptr::eq(from, to), copied);
    }

    /// With the copy forced, the writer never holds the capture surface: it
    /// gets a different pixel buffer with the same size and timing, also
    /// after a size change.
    #[test]
    fn writer_gets_a_copy_of_each_screen_frame_when_forced() {
        let mut copier = FrameCopier::new(5, true);
        for (index, (width, height)) in [(64, 48), (64, 48), (32, 16)].into_iter().enumerate() {
            let source = capture_frame(&capture_surfaces(1, width, height)[0], index as i64);
            let copy = copier.prepare(source.clone());
            assert_copied(&source, &copy, true);
            let to = copy.image_buf().unwrap();
            assert_eq!((to.width(), to.height()), (width, height));
            assert_eq!(copy.pts(), source.pts());
        }
        assert_eq!(copier.counts.copied, 3);
        assert_eq!(copier.counts.passed_through, 0);
    }

    /// Frames still waiting before the muxer hold capture surfaces too, also
    /// when those surfaces were idle the last time the copier looked.
    #[test]
    fn frames_queued_before_the_muxer_count_as_held() {
        let depth = 5;
        let pool = capture_surfaces(depth, 64, 48);
        let mut copier = FrameCopier::new(depth, false);
        for (index, surface) in pool.iter().enumerate() {
            let frame = capture_frame(surface, index as i64);
            assert_copied(&frame, &copier.prepare(frame.clone()), false);
        }
        assert!(pool.iter().all(|surface| surface.use_count() == 0));

        let queued: Vec<_> = pool[1..4]
            .iter()
            .enumerate()
            .map(|(index, surface)| capture_frame(surface, 10 + index as i64))
            .collect();
        let next = capture_frame(&pool[0], 20);
        assert_copied(&next, &copier.prepare(next.clone()), true);
        drop(queued);
    }

    /// Frames with no IOSurface cannot be tracked, so they are always copied.
    #[test]
    fn untracked_frames_are_copied() {
        let mut copier = FrameCopier::new(8, false);
        let source = screen_frame(64, 48, 0);
        assert_copied(&source, &copier.prepare(source.clone()), true);
    }

    #[test]
    fn failed_copier_setup_is_retried() {
        let failed = |since: Duration| {
            let mut copier = FrameCopier::new(5, true);
            copier.pool = Some(FrameCopyPool {
                size: (64, 48),
                scaler: None,
                set_up_at: std::time::Instant::now().checked_sub(since).unwrap(),
            });
            copier
        };
        let source = screen_frame(64, 48, 0);

        let mut copier = failed(Duration::ZERO);
        assert_copied(&source, &copier.prepare(source.clone()), false);
        assert_eq!(copier.counts.copy_failed, 1);

        let mut copier = failed(FRAME_COPIER_RETRY);
        assert_copied(&source, &copier.prepare(source.clone()), true);
        assert!(copier.pool.unwrap().scaler.is_some());
    }

    /// Surfaces standing in for a ScreenCaptureKit pool. Like the real one,
    /// a surface is free again once no pixel buffer in this process wraps it.
    fn capture_surfaces(count: usize, width: usize, height: usize) -> Vec<arc::R<cidre::io::Surf>> {
        use cidre::{cf, cv};
        let io_props = cf::Dictionary::new();
        let keys: [&cf::Type; 1] = [cv::pixel_buffer::keys::io_surf_props().as_ref()];
        let values: [&cf::Type; 1] = [io_props.as_ref()];
        let attrs = cf::Dictionary::with_keys_values(&keys, &values).unwrap();
        (0..count)
            .map(|_| {
                let buf =
                    cv::PixelBuf::new(width, height, cv::PixelFormat::_420V, Some(&attrs)).unwrap();
                buf.io_surf().unwrap().retained()
            })
            .collect()
    }

    fn capture_frame(surface: &cidre::io::Surf, index: i64) -> arc::R<cidre::cm::SampleBuf> {
        use cidre::{cm, cv};
        let buf = cv::PixelBuf::with_io_surf(surface, None).unwrap();
        let desc = cm::VideoFormatDesc::with_image_buf(&buf).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::new(index, 30),
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(&buf, true, None, std::ptr::null(), &desc, &timing).unwrap()
    }

    struct WriterRun {
        counts: FrameCopyCounts,
        starved: u64,
        most_capture_surfaces_in_writer: usize,
    }

    /// Delivers a frame from the next free capture surface each tick, as
    /// ScreenCaptureKit does, and counts the ticks with no free surface. The
    /// writer keeps each frame until `release_after(tick)` ticks later.
    fn run_writer(
        copier: &mut FrameCopier,
        capture_queue_depth: usize,
        ticks: u64,
        release_after: impl Fn(u64) -> u64,
    ) -> WriterRun {
        let pool = capture_surfaces(capture_queue_depth, 64, 48);
        let mut writer = std::collections::VecDeque::<(u64, arc::R<cidre::cm::SampleBuf>)>::new();
        let mut starved = 0;
        let mut most_capture_surfaces_in_writer = 0;
        for tick in 0..ticks {
            while writer
                .front()
                .is_some_and(|(release_at, _)| *release_at <= tick)
            {
                writer.pop_front();
            }
            let Some(surface) = pool.iter().find(|surface| surface.use_count() == 0) else {
                starved += 1;
                continue;
            };
            let frame = copier.prepare(capture_frame(surface, tick as i64));
            let release_at = (tick + release_after(tick)).max(tick + 1);
            writer.push_back((release_at, frame));
            most_capture_surfaces_in_writer = most_capture_surfaces_in_writer.max(
                pool.iter()
                    .filter(|surface| surface.use_count() > 0)
                    .count(),
            );
        }
        WriterRun {
            counts: copier.counts,
            starved,
            most_capture_surfaces_in_writer,
        }
    }

    #[test]
    fn frames_go_to_the_writer_uncopied_while_it_keeps_up() {
        for depth in [3, 5, 8] {
            let mut copier = FrameCopier::new(depth, false);
            let run = run_writer(&mut copier, depth, 300, |_| 1);
            assert_eq!(run.starved, 0, "depth {depth}");
            assert_eq!(run.counts.passed_through, 300, "depth {depth}");
            assert_eq!(run.counts.copied, 0, "depth {depth}");
        }
    }

    /// A writer that holds frames for seconds at a time, as AVAssetWriter
    /// does under load, never takes the capture surfaces ScreenCaptureKit
    /// needs to keep delivering, and the copy stops once it catches up.
    #[test]
    fn a_lagging_writer_never_starves_screen_capture() {
        let lagging = |tick: u64| match tick {
            100..250 => 250 - tick + 30,
            400..700 => 45,
            _ => 1,
        };
        for depth in [3, 5, 8] {
            let mut copier = FrameCopier::new(depth, false);
            let run = run_writer(&mut copier, depth, 1000, lagging);
            assert_eq!(run.starved, 0, "depth {depth}");
            assert!(
                run.most_capture_surfaces_in_writer <= depth - FREE_CAPTURE_SURFACES,
                "depth {depth}: writer held {} capture surfaces",
                run.most_capture_surfaces_in_writer
            );
            assert_eq!(run.counts.passed_through + run.counts.copied, 1000);
            assert_eq!(run.counts.copy_failed, 0);
            assert!(run.counts.copied > 0, "depth {depth}: nothing was copied");
            assert!(
                run.counts.passed_through > 400,
                "depth {depth}: only {} frames went through uncopied",
                run.counts.passed_through
            );

            let mut uncopied = FrameCopier::new(depth, false);
            uncopied.max_held = depth;
            let control = run_writer(&mut uncopied, depth, 1000, lagging);
            assert!(
                control.starved > 100,
                "depth {depth}: the stall went unseen"
            );
        }
    }

    /// Runs against the real ScreenCaptureKit, so it needs screen recording
    /// permission and content that changes on every frame (a spinning layer
    /// in a window does). Run with
    /// `cargo test -p cap-recording --lib screen_capture_kit -- --ignored --nocapture --test-threads=1`.
    mod screen_capture_kit {
        use super::*;
        use cidre::sc;
        use std::sync::mpsc;
        use std::time::Instant;

        const RUN: Duration = Duration::from_secs(4);

        fn display_size() -> (usize, usize) {
            let size = scap_targets::Display::primary()
                .raw_handle()
                .physical_size()
                .unwrap();
            (size.width() as usize, size.height() as usize)
        }

        async fn capture(fps: u32, on_frame: impl FnMut(arc::R<cidre::cm::SampleBuf>) + 'static) {
            let (width, height) = display_size();
            let config = scap_screencapturekit::StreamCfgBuilder::default()
                .with_width(width)
                .with_height(height)
                .with_fps(fps as f32)
                .with_queue_depth(screen_capture::capture_queue_depth(fps) as isize)
                .build();
            let mut on_frame = on_frame;
            let content = sc::ShareableContent::current().await.unwrap();
            let filter = scap_targets::Display::primary()
                .raw_handle()
                .as_content_filter(content)
                .unwrap();
            let capturer = scap_screencapturekit::Capturer::builder(filter, config)
                .with_output_sample_buf_cb(move |frame| {
                    if let scap_screencapturekit::Frame::Screen(frame) = frame {
                        on_frame(frame.sample_buf().retained());
                    }
                })
                .build()
                .unwrap();
            capturer.start().await.unwrap();
            tokio::time::sleep(RUN).await;
            capturer.stop().await.unwrap();
        }

        /// Frames delivered while a writer keeps every frame it gets for
        /// `hold`, and what the copier did with them.
        async fn lagging_writer(
            fps: u32,
            hold: Duration,
            max_held: Option<usize>,
        ) -> (u64, FrameCopyCounts) {
            let (writer_tx, writer_rx) = mpsc::channel::<(Instant, arc::R<cidre::cm::SampleBuf>)>();
            let writer = std::thread::spawn(move || {
                while let Ok((received, frame)) = writer_rx.recv() {
                    std::thread::sleep(hold.saturating_sub(received.elapsed()));
                    drop(frame);
                }
            });
            let result = Arc::new(Mutex::new((0, FrameCopyCounts::default())));
            let mut copier = FrameCopier::new(screen_capture::capture_queue_depth(fps), false);
            if let Some(max_held) = max_held {
                copier.max_held = max_held;
            }
            let frame_result = result.clone();
            capture(fps, move |frame| {
                let frame = copier.prepare(frame);
                let _ = writer_tx.send((Instant::now(), frame));
                let mut result = frame_result.lock().unwrap();
                result.0 += 1;
                result.1 = copier.counts;
            })
            .await;
            writer.join().unwrap();
            *result.lock().unwrap()
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs screen recording permission and a screen that changes every frame"]
        async fn a_lagging_writer_never_starves_screen_capture_kit() {
            let fps = 30;
            let depth = screen_capture::capture_queue_depth(fps);
            let hold = Duration::from_millis(500);
            let (keeping_up, _) = lagging_writer(fps, Duration::ZERO, None).await;
            let (adaptive, counts) = lagging_writer(fps, hold, None).await;
            let (uncopied, _) = lagging_writer(fps, hold, Some(depth)).await;
            println!(
                "{fps} fps, queue depth {depth}, writer holds frames {hold:?}, frames in {RUN:?}: \
                 writer keeping up {keeping_up}, adaptive copy {adaptive} {counts:?}, \
                 never copied {uncopied}"
            );
            assert!(keeping_up >= u64::from(fps) * RUN.as_secs() * 9 / 10);
            assert!(adaptive >= keeping_up * 9 / 10);
            assert!(counts.copied > 0 && counts.passed_through > 0);
            assert!(uncopied <= keeping_up * 6 / 10);
        }

        fn cpu_time() -> Duration {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
            unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
            let usage = unsafe { usage.assume_init() };
            let time = |t: libc::timeval| {
                Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
            };
            time(usage.ru_utime) + time(usage.ru_stime)
        }

        /// What the real AVAssetWriter leaves to copy at the display's own
        /// size, against copying every frame.
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs screen recording permission and a screen that changes every frame"]
        async fn real_writer_frame_copies() {
            let (width, height) = display_size();
            let fps_runs: Vec<u32> = std::env::var("CAP_FRAME_COPY_TEST_FPS")
                .ok()
                .and_then(|fps| fps.split(',').map(|fps| fps.parse().ok()).collect())
                .unwrap_or_else(|| vec![30, 60]);
            for fps in fps_runs {
                for always_copy in [true, false] {
                    let directory = tempfile::tempdir().unwrap();
                    let info = VideoInfo::from_raw(
                        cap_media_info::RawVideoFormat::Nv12,
                        width as u32,
                        height as u32,
                        fps,
                    );
                    let mut muxer = <AVFoundationMp4Muxer as Muxer>::setup(
                        AVFoundationMp4MuxerConfig::default(),
                        directory.path().join("display.mp4"),
                        Some(info),
                        None,
                        Arc::new(AtomicBool::new(false)),
                        &mut TaskPool::default(),
                    )
                    .await
                    .unwrap();
                    muxer.frame_copier =
                        FrameCopier::new(screen_capture::capture_queue_depth(fps), always_copy);
                    let muxer = Arc::new(Mutex::new(muxer));
                    let frame_muxer = muxer.clone();
                    let in_muxer = Arc::new(Mutex::new((0u64, Duration::ZERO)));
                    let frame_in_muxer = in_muxer.clone();
                    let mut first_pts = None;
                    let cpu_at_start = cpu_time();
                    capture(fps, move |sample_buf| {
                        let pts = sample_buf.pts();
                        let first = *first_pts.get_or_insert(pts.as_secs());
                        let timestamp = Duration::from_secs_f64((pts.as_secs() - first).max(0.0));
                        let frame = screen_capture::VideoFrame {
                            sample_buf,
                            timestamp: Timestamp::Instant(Instant::now()),
                            capture: None,
                        };
                        let started = Instant::now();
                        frame_muxer
                            .lock()
                            .unwrap()
                            .send_video_frame(frame, timestamp)
                            .unwrap();
                        let mut in_muxer = frame_in_muxer.lock().unwrap();
                        in_muxer.0 += 1;
                        in_muxer.1 += started.elapsed();
                    })
                    .await;
                    let cpu = cpu_time().saturating_sub(cpu_at_start);
                    let mut muxer = muxer.lock().unwrap();
                    let counts = muxer.frame_copier.counts;
                    muxer.finish(RUN).unwrap().unwrap();
                    let (frames, time_in_muxer) = *in_muxer.lock().unwrap();
                    println!(
                        "{width}x{height} {fps} fps always_copy={always_copy}: {frames} frames, \
                         {counts:?}, send_video_frame {:?}/frame, process CPU {cpu:?} over {RUN:?}",
                        time_in_muxer / frames.max(1) as u32
                    );
                    assert_eq!(counts.passed_through + counts.copied, frames);
                    assert_eq!(counts.copy_failed, 0);
                }
            }
        }
    }

    /// The writers behind a resumed Studio segment that got no screen frame
    /// before Pause, and a segment whose camera got no frame. They report an
    /// empty output the recorder can leave out, not a failed one.
    #[tokio::test]
    async fn finishing_without_a_frame_reports_no_video_frames() {
        let directory = tempfile::tempdir().unwrap();
        let info = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 1280, 720, 30);
        let mut tasks = TaskPool::default();

        let mut screen = <AVFoundationMp4Muxer as Muxer>::setup(
            AVFoundationMp4MuxerConfig::default(),
            directory.path().join("display.mp4"),
            Some(info),
            None,
            Arc::new(AtomicBool::new(false)),
            &mut tasks,
        )
        .await
        .unwrap();
        let error = screen.finish(Duration::from_secs(1)).unwrap_err();
        assert!(error.is::<NoVideoFramesCaptured>(), "screen: {error:#}");

        let mut camera = <AVFoundationCameraMuxer as Muxer>::setup(
            AVFoundationCameraMuxerConfig::default(),
            directory.path().join("camera.mp4"),
            Some(info),
            None,
            Arc::new(AtomicBool::new(true)),
            &mut tasks,
        )
        .await
        .unwrap();
        let error = camera.finish(Duration::from_secs(1)).unwrap_err();
        assert!(
            error
                .chain()
                .any(|cause| cause.is::<NoVideoFramesCaptured>()),
            "camera: {error:#}"
        );
    }

    mod mp4_muxer_buffer_size {
        use super::*;

        #[test]
        fn instant_mode_buffer_is_larger_than_normal() {
            let instant = DEFAULT_MP4_MUXER_BUFFER_SIZE_INSTANT;
            let normal = DEFAULT_MP4_MUXER_BUFFER_SIZE;
            assert!(
                instant > normal,
                "Instant mode buffer ({instant}) should be larger than normal mode buffer ({normal})"
            );
        }

        #[test]
        fn instant_mode_default_is_240() {
            assert_eq!(DEFAULT_MP4_MUXER_BUFFER_SIZE_INSTANT, 240);
        }

        #[test]
        fn normal_mode_default_is_60() {
            assert_eq!(DEFAULT_MP4_MUXER_BUFFER_SIZE, 60);
        }

        #[test]
        fn env_override_takes_precedence() {
            unsafe {
                std::env::set_var("CAP_MP4_MUXER_BUFFER_SIZE", "500");
            }
            let normal = get_mp4_muxer_buffer_size(false);
            let instant = get_mp4_muxer_buffer_size(true);
            unsafe {
                std::env::remove_var("CAP_MP4_MUXER_BUFFER_SIZE");
            }
            assert_eq!(normal, 500);
            assert_eq!(instant, 500);
        }

        #[test]
        fn invalid_env_falls_back_to_defaults() {
            unsafe {
                std::env::set_var("CAP_MP4_MUXER_BUFFER_SIZE", "not_a_number");
            }
            let normal = get_mp4_muxer_buffer_size(false);
            let instant = get_mp4_muxer_buffer_size(true);
            unsafe {
                std::env::remove_var("CAP_MP4_MUXER_BUFFER_SIZE");
            }
            assert_eq!(normal, DEFAULT_MP4_MUXER_BUFFER_SIZE);
            assert_eq!(instant, DEFAULT_MP4_MUXER_BUFFER_SIZE_INSTANT);
        }
    }

    mod channel_pressure_tracker {
        use super::*;

        #[test]
        fn pressure_depth_handles_out_of_order_and_failed_sends() {
            let (mut tracker, depth) = ChannelPressureTracker::new(1);

            ChannelPressureTracker::on_recv(&depth);
            assert_eq!(depth.load(std::sync::atomic::Ordering::Relaxed), 0);

            tracker.on_send();
            assert_eq!(depth.load(std::sync::atomic::Ordering::Relaxed), 1);

            tracker.on_send_failed();
            assert_eq!(depth.load(std::sync::atomic::Ordering::Relaxed), 0);

            tracker.on_send();
            assert_eq!(depth.load(std::sync::atomic::Ordering::Relaxed), 1);

            ChannelPressureTracker::on_recv(&depth);
            assert_eq!(depth.load(std::sync::atomic::Ordering::Relaxed), 0);
        }
    }

    mod mp4_audio_finish_timeout {
        use super::*;

        #[test]
        fn instant_mode_waits_longer_for_audio_drain() {
            assert!(get_mp4_audio_finish_timeout(true) > get_mp4_audio_finish_timeout(false));
        }

        #[test]
        fn normal_mode_audio_finish_timeout_is_two_seconds() {
            assert_eq!(
                get_mp4_audio_finish_timeout(false),
                DEFAULT_MP4_AUDIO_FINISH_TIMEOUT
            );
        }

        #[test]
        fn instant_mode_audio_finish_timeout_is_eight_seconds() {
            assert_eq!(
                get_mp4_audio_finish_timeout(true),
                DEFAULT_MP4_AUDIO_FINISH_TIMEOUT_INSTANT
            );
        }
    }
}
