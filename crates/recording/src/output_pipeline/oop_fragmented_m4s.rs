mod encoder;

use super::core::{
    BlockingThreadFinish, DiskSpaceMonitor, HealthSender, PipelineHealthEvent, SharedHealthSender,
    frame_timing_log_threshold_ms, resolve_oop_thread_finish, wait_for_blocking_thread_finish,
};
use super::macos_frame_convert::fill_frame_from_sample_buf;
use super::oop_muxer::{
    MuxerSubprocessConfig, RespawningMuxerSubprocess, VideoStreamInit, WriterGuard,
    resolve_muxer_binary,
};
use crate::{
    AudioFrame, AudioMuxer, Muxer, SharedPauseState, TaskPool, VideoMuxer, screen_capture,
};
use anyhow::{Context, anyhow};
use cap_enc_ffmpeg::fragment_manifest::FragmentManifestTracker;
use cap_enc_ffmpeg::h264::{H264EncoderBuilder, H264Preset};
use cap_enc_ffmpeg::h264_packet::worker;
use cap_enc_ffmpeg::segmented_stream::{DiskSpaceCallback, SegmentCompletedEvent};
use cap_media_info::{AudioInfo, VideoInfo};
use encoder::{Encoder, Input};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    thread::JoinHandle,
    time::Duration,
};
use tracing::*;

fn get_muxer_buffer_size() -> usize {
    std::env::var("CAP_MUXER_BUFFER_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
}

const DEFAULT_MAX_RESPAWNS: u32 = 3;

struct FrameDropTracker {
    drops_in_window: u32,
    frames_in_window: u32,
    total_drops: u64,
    total_frames: u64,
    last_check: std::time::Instant,
    health_tx: SharedHealthSender,
    source: &'static str,
}

impl FrameDropTracker {
    fn new(health_tx: SharedHealthSender, source: &'static str) -> Self {
        Self {
            drops_in_window: 0,
            frames_in_window: 0,
            total_drops: 0,
            total_frames: 0,
            last_check: std::time::Instant::now(),
            health_tx,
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
        self.check_drop_rate();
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
                        "OOP M4S muxer frame drop rate exceeds 5% threshold"
                    );
                    self.health_tx.emit(PipelineHealthEvent::FrameDropRateHigh {
                        source: self.source.to_string(),
                        rate_pct: drop_rate,
                    });
                } else if self.drops_in_window > 0 {
                    debug!(
                        frames = self.frames_in_window,
                        drops = self.drops_in_window,
                        drop_rate_pct = format!("{:.1}%", drop_rate),
                        "OOP M4S muxer frame stats"
                    );
                }
            }
            self.drops_in_window = 0;
            self.frames_in_window = 0;
            self.last_check = std::time::Instant::now();
        }
    }
}

struct QueuedFrame {
    sample: cidre::arc::R<cidre::cm::SampleBuf>,
    timestamp: Duration,
    reusable: bool,
    _lease: Arc<()>,
}

struct CaptureQueue {
    originals: Arc<()>,
    copies: Arc<()>,
    original_limit: usize,
    copy_limit: usize,
}

impl CaptureQueue {
    fn new(info: VideoInfo) -> Self {
        let fps = info.frame_rate.0 as f32 / info.frame_rate.1.max(1) as f32;
        let depth = screen_capture::capture_queue_depth(fps) as usize;
        let bytes = (info.width as usize)
            .next_multiple_of(256)
            .saturating_mul((info.height as usize).next_multiple_of(16))
            .saturating_mul(3)
            / 2;
        Self {
            originals: Arc::new(()),
            copies: Arc::new(()),
            original_limit: depth - 2,
            copy_limit: (192 * 1024 * 1024) / bytes.max(1),
        }
    }

    fn startup_budget(&self, info: VideoInfo, queue_size: usize) -> Duration {
        // Leave half the available frames for the next launch and replay if this one stalls.
        let frames = self.copy_limit.min(queue_size);
        let seconds = frames as f64 * f64::from(info.frame_rate.1.max(1))
            / f64::from(info.frame_rate.0.max(1));
        Duration::from_secs_f64(seconds * 0.5)
            .clamp(Duration::from_millis(160), Duration::from_millis(1500))
    }

    fn prepare(
        &self,
        sample: cidre::arc::R<cidre::cm::SampleBuf>,
        timestamp: Duration,
        info: VideoInfo,
    ) -> anyhow::Result<Option<QueuedFrame>> {
        // ScreenCaptureKit needs two free surfaces to keep producing frames while a worker restarts.
        let (sample, lease) = if info.pixel_format != cap_media_info::Pixel::NV12
            || Arc::strong_count(&self.originals) <= self.original_limit
        {
            (sample, self.originals.clone())
        } else if Arc::strong_count(&self.copies) <= self.copy_limit {
            (
                worker::copy_sample(&sample, info.width, info.height)?,
                self.copies.clone(),
            )
        } else {
            return Ok(None);
        };
        Ok(Some(QueuedFrame {
            sample,
            timestamp,
            reusable: Arc::ptr_eq(&lease, &self.originals),
            _lease: lease,
        }))
    }
}

type VideoFrameItem = Option<QueuedFrame>;

struct EncoderState {
    video_tx: std::sync::mpsc::SyncSender<VideoFrameItem>,
    encoder_handle: Option<JoinHandle<anyhow::Result<()>>>,
    /// Resolves once the encoder worker is up. The take does not wait for
    /// it: frames wait in `video_tx` meanwhile, in order.
    ready: Option<tokio::sync::oneshot::Receiver<anyhow::Result<()>>>,
    /// Frames sent and not yet taken by the encoder thread, and the most
    /// there have been.
    queued: Arc<std::sync::atomic::AtomicUsize>,
    peak: Arc<std::sync::atomic::AtomicUsize>,
}

impl EncoderState {
    /// `Err` once the worker failed to start: the take ends with the error
    /// a failed setup gave before the worker started in parallel.
    fn check_ready(&mut self) -> anyhow::Result<()> {
        let Some(ready) = self.ready.as_mut() else {
            return Ok(());
        };
        match ready.try_recv() {
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Ok(()),
            Ok(result) => {
                self.ready = None;
                result.context("Unable to start recording encoder")
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.ready = None;
                Err(anyhow!("Encoder exited during startup"))
            }
        }
    }
}

pub struct OutOfProcessFragmentedM4SMuxerConfig {
    pub segment_duration: Duration,
    pub preset: H264Preset,
    pub bpp: f32,
    pub video_bitrate: Option<u32>,
    pub output_size: Option<(u32, u32)>,
    pub shared_pause_state: Option<SharedPauseState>,
    pub disk_space_callback: Option<DiskSpaceCallback>,
    pub segment_tx: Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>,
    pub max_respawns: u32,
}

impl Default for OutOfProcessFragmentedM4SMuxerConfig {
    fn default() -> Self {
        Self {
            segment_duration: Duration::from_secs(2),
            preset: H264Preset::Ultrafast,
            bpp: H264EncoderBuilder::QUALITY_BPP,
            video_bitrate: None,
            output_size: None,
            shared_pause_state: None,
            disk_space_callback: None,
            segment_tx: None,
            max_respawns: DEFAULT_MAX_RESPAWNS,
        }
    }
}

pub struct OutOfProcessFragmentedM4SMuxer {
    base_path: PathBuf,
    video_config: VideoInfo,
    segment_duration: Duration,
    preset: H264Preset,
    bpp: f32,
    output_size: Option<(u32, u32)>,
    state: Option<EncoderState>,
    pause: SharedPauseState,
    frame_drops: FrameDropTracker,
    queue: CaptureQueue,
    disk_space_callback: Option<DiskSpaceCallback>,
    segment_tx: Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>,
    health_tx: SharedHealthSender,
    max_respawns: u32,
}

impl Muxer for OutOfProcessFragmentedM4SMuxer {
    type Config = OutOfProcessFragmentedM4SMuxerConfig;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        _audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        _tasks: &mut TaskPool,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let video_config = video_config
            .ok_or_else(|| anyhow!("invariant: video config expected for OOP muxer"))?;

        std::fs::create_dir_all(&output_path)
            .with_context(|| format!("Failed to create OOP segments directory: {output_path:?}"))?;

        let pause = config
            .shared_pause_state
            .unwrap_or_else(|| SharedPauseState::new(pause_flag));

        let mut muxer = Self {
            base_path: output_path,
            video_config,
            segment_duration: config.segment_duration,
            preset: config.preset,
            bpp: H264EncoderBuilder::bpp_for_video_bitrate(
                config.bpp,
                config.video_bitrate,
                &video_config,
                config.output_size,
            ),
            output_size: config.output_size,
            state: None,
            pause,
            frame_drops: FrameDropTracker::new(SharedHealthSender::new(), "muxer:macos-oop"),
            queue: CaptureQueue::new(video_config),
            disk_space_callback: config.disk_space_callback,
            segment_tx: config.segment_tx,
            health_tx: SharedHealthSender::new(),
            max_respawns: config.max_respawns,
        };
        muxer.start_encoder()?;
        Ok(muxer)
    }

    fn stop(&mut self) {
        if let Some(state) = &self.state {
            if state.video_tx.try_send(None).is_ok() {
                return;
            }
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(50));
                match state.video_tx.try_send(None) {
                    Ok(()) => return,
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                        trace!("OOP M4S encoder channel closed during stop retry");
                        return;
                    }
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                }
            }
            warn!(
                "OOP M4S encoder channel still full after retries, finish() will deliver sentinel"
            );
        }
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        match self.state.take() {
            Some(mut state) => {
                let ready = state.ready.take();
                let finished = finish_oop_encoder(state, timestamp);
                // A take stopped before any frame reached a worker that
                // failed to start still reports that failure.
                if let Some(mut ready) = ready
                    && let Ok(Err(error)) = ready.try_recv()
                {
                    return Ok(Err(error.context("Unable to start recording encoder")));
                }
                finished
            }
            None => Ok(Ok(())),
        }
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health_tx.set(tx);
        self.frame_drops.health_tx = self.health_tx.clone();
    }
}

fn finish_oop_encoder(
    mut state: EncoderState,
    _timestamp: Duration,
) -> anyhow::Result<anyhow::Result<()>> {
    drop(state.video_tx);

    let thread_result = state
        .encoder_handle
        .take()
        .map(|handle| {
            wait_for_blocking_thread_finish(handle, Duration::from_secs(10), "OOP encoder")
        })
        .unwrap_or(BlockingThreadFinish::Clean);

    resolve_oop_thread_finish(thread_result)
}

impl OutOfProcessFragmentedM4SMuxer {
    /// Starts the encoder worker in parallel with the take. Setup does not
    /// wait for it: the take starts at once, frames wait in the bounded
    /// channel in front of the encoder thread until the worker is up, and
    /// then go to it in order. A worker that fails to start ends the take
    /// with the same error a failed setup gave.
    fn start_encoder(&mut self) -> anyhow::Result<()> {
        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "OOP M4S muxer encoder channel buffer size"
        );

        let bin_path =
            resolve_muxer_binary().with_context(|| "cap-muxer binary not found for OOP muxer")?;

        let (video_tx, video_rx) = std::sync::mpsc::sync_channel::<VideoFrameItem>(buffer_size);

        let base_path = self.base_path.clone();
        let video_config = self.video_config;
        let startup_budget = self.queue.startup_budget(video_config, buffer_size);
        let segment_duration = self.segment_duration;
        let preset = self.preset;
        let bpp = self.bpp;
        let output_size = self.output_size;
        let disk_space_callback = self.disk_space_callback.clone();
        let segment_tx = self.segment_tx.clone();
        let health_tx = self.health_tx.clone();
        let max_respawns = self.max_respawns;

        let (sender, receiver) = std::os::unix::net::UnixStream::pair()?;
        let config = worker::Config::new(video_config, preset, bpp, output_size)?;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let queued = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let thread_queued = queued.clone();
        let thread_peak = peak.clone();
        let encoder_handle = std::thread::Builder::new()
            .name("oop-m4s-segment-encoder".to_string())
            .spawn(move || {
                let mut last_timestamp: Option<Duration> = None;
                let startup = std::time::Instant::now();
                let mut encoder = match Encoder::start(
                    bin_path.clone(),
                    config,
                    health_tx.clone(),
                    max_respawns,
                    sender,
                    startup_budget,
                ) {
                    Ok(encoder) => encoder,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return Ok(());
                    }
                };
                info!(
                    startup_ms = startup.elapsed().as_millis() as u64,
                    waiting_frames = thread_queued.load(std::sync::atomic::Ordering::Relaxed),
                    "OOP M4S encoder worker ready"
                );
                if ready_tx.send(Ok(())).is_err() {
                    return Ok(());
                }
                let Ok(Some(first)) = video_rx.recv() else {
                    return Ok(());
                };
                let stream = &encoder.stream;
                let video_init = VideoStreamInit {
                    codec: wire_codec_for(&stream.codec),
                    width: stream.width,
                    height: stream.height,
                    frame_rate: stream.frame_rate,
                    time_base: stream.time_base,
                    extradata: stream.extradata.clone(),
                    segment_duration_ms: segment_duration.as_millis().min(u32::MAX as u128) as u32,
                };

                let mut tracker = FragmentManifestTracker::new(
                    base_path.clone(),
                    &video_config,
                    segment_duration,
                );
                if let Some(tx) = segment_tx.clone() {
                    tracker.set_segment_callback(tx);
                }
                tracker.write_initial_manifest();

                let config = MuxerSubprocessConfig {
                    output_directory: base_path.clone(),
                    init_segment_name: FragmentManifestTracker::init_segment_name().to_string(),
                    media_segment_pattern: FragmentManifestTracker::media_segment_pattern()
                        .to_string(),
                    video_init: Some(video_init),
                    audio_init: None,
                };

                let mut subprocess = RespawningMuxerSubprocess::with_guard(
                    bin_path,
                    config,
                    health_tx.get(),
                    max_respawns,
                    Some(WriterGuard {
                        socket: receiver,
                        startup_timeout: encoder.recovery_timeout,
                    }),
                )
                .context("Failed to spawn cap-muxer subprocess")?;

                let mut disk_monitor = DiskSpaceMonitor::new();
                let _ = disk_space_callback;
                disk_monitor.poll(&base_path, &health_tx);

                let deliver = |child: &mut RespawningMuxerSubprocess, packets: Vec<_>| {
                    packets
                        .into_iter()
                        .try_for_each(|packet| child.write_encoded_video(packet))
                };

                let mut slow_convert_count = 0u32;
                let mut slow_encode_count = 0u32;
                let mut total_frames = 0u64;
                let mut disk_exhausted = false;
                let mut encoder_result = Ok(());
                let slow_threshold_ms = frame_timing_log_threshold_ms(&video_config);

                let inputs = std::iter::once(first)
                    .chain(video_rx.into_iter().map_while(std::convert::identity));
                for frame in inputs {
                    thread_queued.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                    let timestamp = frame.timestamp;
                    last_timestamp = Some(timestamp);

                    match disk_monitor.poll(&base_path, &health_tx) {
                        super::core::DiskSpacePollResult::Exhausted { .. } => {
                            disk_exhausted = true;
                        }
                        super::core::DiskSpacePollResult::Stopped => {
                            disk_exhausted = true;
                        }
                        _ => {}
                    }

                    if disk_exhausted {
                        continue;
                    }

                    if subprocess.has_failed() {
                        break;
                    }

                    let convert_start = std::time::Instant::now();
                    let input = if encoder.uses_surfaces() {
                        Input::Surface(frame)
                    } else {
                        let (index, output) = match encoder.acquire() {
                            Ok(slot) => slot,
                            Err(error) => {
                                encoder_result = Err(error);
                                break;
                            }
                        };
                        if let Err(error) = fill_frame_from_sample_buf(&frame.sample, output) {
                            encoder_result =
                                Err(anyhow!("Unable to convert captured video frame: {error:?}"));
                            break;
                        }
                        drop(frame);
                        Input::Shared(index)
                    };
                    if convert_start.elapsed().as_millis() > slow_threshold_ms {
                        slow_convert_count += 1;
                    }
                    let encode_start = std::time::Instant::now();
                    let result = encoder.encode(input, timestamp);
                    if encode_start.elapsed().as_millis() > slow_threshold_ms {
                        slow_encode_count += 1;
                    }
                    match result {
                        Ok(packets) => {
                            if deliver(&mut subprocess, packets).is_err() {
                                break;
                            }
                            tracker.on_frame(timestamp);
                        }
                        Err(error) => {
                            encoder_result = Err(error);
                            break;
                        }
                    }

                    total_frames += 1;
                }

                let final_ts = last_timestamp.unwrap_or(Duration::ZERO);
                info!(
                    peak_queued_frames = thread_peak.load(std::sync::atomic::Ordering::Relaxed),
                    "OOP M4S encoder queue"
                );

                if !subprocess.has_failed() && encoder_result.is_ok() {
                    encoder_result = encoder.finish().and_then(|packets| {
                        deliver(&mut subprocess, packets).map_err(anyhow::Error::from)
                    });
                }
                if encoder_result.is_ok() && !subprocess.has_failed() {
                    encoder.acknowledge_finish();
                }
                drop(encoder);
                let subprocess_report = subprocess.finish()?;
                encoder_result.map_err(|error| {
                    super::oop_muxer::MuxerSubprocessFinishError::Reaped(
                        super::oop_muxer::MuxerSubprocessError::Encoder(error),
                    )
                })?;
                tracker.finalize(final_ts);

                if total_frames > 0 {
                    debug!(
                        total_frames = total_frames,
                        slow_converts = slow_convert_count,
                        slow_encodes = slow_encode_count,
                        slow_convert_pct = format!(
                            "{:.1}%",
                            100.0 * slow_convert_count as f64 / total_frames as f64
                        ),
                        slow_encode_pct = format!(
                            "{:.1}%",
                            100.0 * slow_encode_count as f64 / total_frames as f64
                        ),
                        subprocess_packets = subprocess_report.packets_written,
                        "OOP M4S encoder timing summary"
                    );
                }

                Ok(())
            })?;

        self.state = Some(EncoderState {
            video_tx,
            encoder_handle: Some(encoder_handle),
            ready: Some(ready_rx),
            queued,
            peak,
        });

        info!(
            path = %self.base_path.display(),
            "Starting OOP M4S fragmented video encoder subprocess"
        );

        Ok(())
    }
}

fn wire_codec_for(codec: &str) -> String {
    match codec {
        "h264_videotoolbox" | "h264_nvenc" | "h264_qsv" | "h264_amf" | "h264_mf" | "libx264" => {
            "libx264".to_string()
        }
        other => other.to_string(),
    }
}

impl VideoMuxer for OutOfProcessFragmentedM4SMuxer {
    type VideoFrame = screen_capture::VideoFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        let Some(adjusted_timestamp) = self.pause.adjust(timestamp)? else {
            return Ok(());
        };

        if let Some(state) = &mut self.state {
            state.check_ready()?;
            let Some(queued) =
                self.queue
                    .prepare(frame.sample_buf, adjusted_timestamp, self.video_config)?
            else {
                self.frame_drops.record_drop();
                return Ok(());
            };
            // Counted before the send: the encoder thread can take the
            // frame before this thread runs again.
            let waiting = state
                .queued
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            let sent = state.video_tx.try_send(Some(queued));
            if sent.is_err() {
                state
                    .queued
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
            match sent {
                Ok(()) => {
                    state
                        .peak
                        .fetch_max(waiting, std::sync::atomic::Ordering::Relaxed);
                    self.frame_drops.record_frame();
                }
                Err(e) => match e {
                    std::sync::mpsc::TrySendError::Full(_) => {
                        self.frame_drops.record_drop();
                    }
                    std::sync::mpsc::TrySendError::Disconnected(_) => {
                        return Err(anyhow!("OOP M4S encoder channel disconnected"));
                    }
                },
            }
        }

        Ok(())
    }
}

impl AudioMuxer for OutOfProcessFragmentedM4SMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_media_info::RawVideoFormat;

    #[test]
    fn frames_wait_for_a_starting_worker_and_a_failed_start_ends_the_take() {
        let state = |ready| EncoderState {
            video_tx: std::sync::mpsc::sync_channel(1).0,
            encoder_handle: None,
            ready: Some(ready),
            queued: Default::default(),
            peak: Default::default(),
        };

        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut starting = state(rx);
        assert!(starting.check_ready().is_ok());
        assert!(starting.ready.is_some());
        tx.send(Ok(())).unwrap();
        assert!(starting.check_ready().is_ok());
        assert!(starting.ready.is_none());

        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut failed = state(rx);
        tx.send(Err(anyhow!("no worker"))).unwrap();
        let error = failed.check_ready().unwrap_err();
        assert!(format!("{error:#}").contains("Unable to start recording encoder"));

        let (tx, rx) = tokio::sync::oneshot::channel::<anyhow::Result<()>>();
        let mut gone = state(rx);
        drop(tx);
        assert!(gone.check_ready().is_err());
    }

    #[test]
    fn worker_startup_budget_leaves_space_to_retry_without_growing_the_queue() {
        let budget = |width, fps, queue| {
            let info = VideoInfo::from_raw(RawVideoFormat::Nv12, width, width * 9 / 16, fps);
            CaptureQueue::new(info).startup_budget(info, queue)
        };
        assert_eq!(budget(640, 30, 60), Duration::from_secs(1));
        assert_eq!(budget(1920, 60, 60), Duration::from_millis(500));
        assert_eq!(budget(3840, 30, 60), Duration::from_secs_f64(8.0 / 30.0));
        assert_eq!(budget(1920, 60, 24), Duration::from_millis(200));
        assert_eq!(budget(3840, 60, 60), Duration::from_millis(160));
        assert_eq!(budget(640, 1, 60), Duration::from_millis(1500));
    }
}
