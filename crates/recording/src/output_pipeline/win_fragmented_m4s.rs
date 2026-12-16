use super::core::{
    BlockingThreadFinish, DiskSpaceMonitor, HealthSender, PipelineHealthEvent, SharedHealthSender,
    combine_finish_errors, wait_for_blocking_thread_finish,
};
use super::frame_pacing::{FramePacer, Paced};
use super::mjpeg::MjpegDecoder;
use super::screen_conversion::{
    ScreenSender, convert_before_encoding, queue_capacity, screen_queue,
};
use super::win::reference_video_frame;
use super::win_d3d11_nv12::{
    ConvertOutcome, D3D11Nv12Converter, D3D11Nv12Lease, HW_CHANNEL_CAPACITY, RING_STARVED_HRESULT,
    record_zero_copy_disabled,
};
use crate::{
    AudioFrame, AudioMuxer, Muxer, SharedPauseState, TaskPool, VideoMuxer,
    output_pipeline::{NativeCameraFrame, camera_frame_to_ffmpeg},
    screen_capture,
    stop_progress::StopProgress,
};
use anyhow::{Context, anyhow};
use cap_enc_ffmpeg::StorageCall;
use cap_enc_ffmpeg::h264::{H264EncoderBuilder, H264Preset};
use cap_enc_ffmpeg::segmented_stream::{
    DiskSpaceCallback, QueueFrameError, SegmentedVideoEncoder, SegmentedVideoEncoderConfig,
};
use cap_media_info::{AudioInfo, Pixel, VideoInfo};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread::JoinHandle,
    time::Duration,
};
use tracing::*;

const DEFAULT_MUXER_BUFFER_SIZE: usize = 240;

fn get_muxer_buffer_size() -> usize {
    std::env::var("CAP_MUXER_BUFFER_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_MUXER_BUFFER_SIZE)
}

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
                        "Windows M4S muxer frame drop rate exceeds 5% threshold"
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
                        "Windows M4S muxer frame stats"
                    );
                }
            }
            self.drops_in_window = 0;
            self.frames_in_window = 0;
            self.last_check = std::time::Instant::now();
        }
    }
}

/// Logs the first encode failures, then every 300th: a warning per frame from
/// a dead encoder pushed its first error out of the size-capped log upload.
fn report_encode_result(
    encoder: &mut SegmentedVideoEncoder,
    result: Result<(), QueueFrameError>,
    failures: &Cell<u64>,
    encode_drops: &RefCell<FrameDropTracker>,
    health_tx: &SharedHealthSender,
    track: &'static str,
) -> bool {
    let encoded = result.is_ok();
    if let Err(error) = result {
        let count = failures.get() + 1;
        failures.set(count);
        if count <= 3 || count.is_multiple_of(300) {
            warn!(track, failures = count, "Failed to encode frame: {error}");
        }
        encode_drops.borrow_mut().record_drop();
    } else {
        encode_drops.borrow_mut().record_frame();
    }
    if let Some(fallback) = encoder.take_encoder_fallback() {
        warn!(
            track,
            failed_encoder = %fallback.failed_encoder,
            error = %fallback.error,
            replacement = %fallback.replacement,
            "Video encoder replaced mid-recording"
        );
        health_tx.emit(PipelineHealthEvent::EncoderRebuilt {
            backend: fallback.replacement,
            attempt: 1,
        });
    }
    encoded
}

const ENCODER_FINISH_LIMIT: Duration = Duration::from_secs(5);

/// Shared by the muxers of one recording. Once a stop asks for it, finishing
/// waits for the encoder thread however long it takes, so a slow encoder is
/// finalized instead of abandoned while still writing.
#[derive(Clone, Debug, Default)]
pub struct EncoderFinishWait {
    without_limit: Arc<AtomicBool>,
    progress: StopProgress,
}

impl EncoderFinishWait {
    pub fn wait_without_limit(&self) {
        self.without_limit.store(true, Ordering::Release);
    }

    /// What the encoders of this recording report while they stop.
    pub(crate) fn progress(&self) -> &StopProgress {
        &self.progress
    }

    fn limit(wait: Option<&Self>) -> Duration {
        match wait {
            Some(wait) if wait.without_limit.load(Ordering::Acquire) => Duration::MAX,
            _ => ENCODER_FINISH_LIMIT,
        }
    }

    fn watch(wait: Option<&Self>, encoder: &mut SegmentedVideoEncoder) -> Option<StorageCall> {
        let wait = wait?;
        wait.progress
            .watch_packets(encoder.packets_written_counter());
        let storage_call = encoder.watch_storage_calls();
        wait.progress.watch_storage_calls(storage_call.clone());
        Some(storage_call)
    }
}

fn finish_encoder_thread(
    handle: JoinHandle<anyhow::Result<()>>,
    label: &str,
    limit: Duration,
) -> BlockingThreadFinish {
    wait_for_blocking_thread_finish(handle, limit, label)
}

trait FinishableEncoderState {
    fn close_channel(&mut self, thread_label: &str);
    fn take_handle(&mut self) -> Option<JoinHandle<anyhow::Result<()>>>;
    fn finish_encoder(
        &self,
        timestamp: Duration,
        finish_label: &str,
        health_tx: &SharedHealthSender,
        limit: Duration,
    ) -> anyhow::Result<()>;
}

fn finish_and_report_flush_failure(
    encoder: &mut SegmentedVideoEncoder,
    _timestamp: Duration,
    finish_label: &str,
    health_tx: &SharedHealthSender,
    limit: Duration,
) -> anyhow::Result<()> {
    let result = encoder
        .finish_within(limit)
        .map_err(|error| anyhow!("{finish_label}: {error:#}"));
    if let Some(failure) = encoder.take_flush_failure() {
        warn!(
            encoder = %failure.encoder,
            error = %failure.error,
            "{finish_label}: frames the encoder held at stop were lost"
        );
        health_tx.emit(PipelineHealthEvent::EncoderTailLost {
            encoder: failure.encoder,
        });
    }
    result
}

impl FinishableEncoderState for EncoderState {
    fn close_channel(&mut self, _: &str) {
        drop(self.video_tx.take());
    }

    fn take_handle(&mut self) -> Option<JoinHandle<anyhow::Result<()>>> {
        self.encoder_handle.take()
    }

    fn finish_encoder(
        &self,
        timestamp: Duration,
        finish_label: &str,
        health_tx: &SharedHealthSender,
        limit: Duration,
    ) -> anyhow::Result<()> {
        match self.encoder.lock() {
            Ok(mut encoder) => finish_and_report_flush_failure(
                &mut encoder,
                timestamp,
                finish_label,
                health_tx,
                limit,
            ),
            Err(_) => Err(anyhow!(
                "{finish_label}: encoder mutex poisoned - recording may be corrupt or incomplete"
            )),
        }
    }
}

impl FinishableEncoderState for CameraEncoderState {
    fn close_channel(&mut self, thread_label: &str) {
        if let Err(error) = self.video_tx.send(None) {
            trace!("{thread_label} channel already closed during finish: {error}");
        }
    }

    fn take_handle(&mut self) -> Option<JoinHandle<anyhow::Result<()>>> {
        self.encoder_handle.take()
    }

    fn finish_encoder(
        &self,
        timestamp: Duration,
        finish_label: &str,
        health_tx: &SharedHealthSender,
        limit: Duration,
    ) -> anyhow::Result<()> {
        match self.encoder.lock() {
            Ok(mut encoder) => finish_and_report_flush_failure(
                &mut encoder,
                timestamp,
                finish_label,
                health_tx,
                limit,
            ),
            Err(_) => Err(anyhow!(
                "{finish_label}: encoder mutex poisoned - recording may be corrupt or incomplete"
            )),
        }
    }
}

fn finish_segmented_encoder_impl(
    state: &mut impl FinishableEncoderState,
    timestamp: Duration,
    thread_label: &str,
    finish_label: &str,
    health_tx: &SharedHealthSender,
    wait: Option<&EncoderFinishWait>,
) -> anyhow::Result<()> {
    let limit = EncoderFinishWait::limit(wait);
    let progress = wait.map(EncoderFinishWait::progress);
    state.close_channel(thread_label);

    let thread_result = state
        .take_handle()
        .map(|handle| finish_encoder_thread(handle, thread_label, limit))
        .unwrap_or(BlockingThreadFinish::Clean);

    let thread_error = match thread_result {
        BlockingThreadFinish::Clean => None,
        BlockingThreadFinish::Failed(error) => Some(error),
        BlockingThreadFinish::TimedOut(error) => return Err(error),
    };

    let storage_stage = progress.map(|progress| {
        progress.step();
        progress.storage_stage(thread_label)
    });
    let finalize_error = state
        .finish_encoder(timestamp, finish_label, health_tx, limit)
        .err();
    drop(storage_stage);

    match (thread_error, finalize_error) {
        (None, None) => Ok(()),
        (Some(error), None) | (None, Some(error)) => Err(error),
        (Some(primary), Some(secondary)) => Err(combine_finish_errors(primary, secondary)),
    }
}

struct EncoderState {
    video_tx: Option<ScreenSender<screen_capture::ScreenFrame>>,
    encoder: Arc<Mutex<SegmentedVideoEncoder>>,
    encoder_handle: Option<JoinHandle<anyhow::Result<()>>>,
}

pub struct WindowsFragmentedM4SMuxer {
    timed_fragments: bool,
    base_path: PathBuf,
    video_config: VideoInfo,
    segment_duration: Duration,
    preset: H264Preset,
    bpp: f32,
    output_size: Option<(u32, u32)>,
    state: Option<EncoderState>,
    pause: SharedPauseState,
    frame_drops: FrameDropTracker,
    started: bool,
    disk_space_callback: Option<DiskSpaceCallback>,
    segment_tx:
        Option<std::sync::mpsc::Sender<cap_enc_ffmpeg::segmented_stream::SegmentCompletedEvent>>,
    offload_segment_bookkeeping: bool,
    health_tx: SharedHealthSender,
    finish_wait: Option<EncoderFinishWait>,
    stop_cut: Option<super::core::StopCut>,
    d3d_device: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
}

pub struct WindowsFragmentedM4SMuxerConfig {
    pub timed_fragments: bool,
    pub segment_duration: Duration,
    pub preset: H264Preset,
    pub bpp: f32,
    pub video_bitrate: Option<u32>,
    pub output_size: Option<(u32, u32)>,
    pub shared_pause_state: Option<SharedPauseState>,
    pub disk_space_callback: Option<DiskSpaceCallback>,
    pub segment_tx:
        Option<std::sync::mpsc::Sender<cap_enc_ffmpeg::segmented_stream::SegmentCompletedEvent>>,
    pub offload_segment_bookkeeping: bool,
    pub finish_wait: Option<EncoderFinishWait>,
    pub d3d_device: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
}

impl Default for WindowsFragmentedM4SMuxerConfig {
    fn default() -> Self {
        Self {
            timed_fragments: false,
            segment_duration: Duration::from_secs(2),
            preset: H264Preset::Ultrafast,
            bpp: H264EncoderBuilder::QUALITY_BPP,
            video_bitrate: None,
            output_size: None,
            shared_pause_state: None,
            disk_space_callback: None,
            segment_tx: None,
            offload_segment_bookkeeping: false,
            finish_wait: None,
            d3d_device: None,
        }
    }
}

impl Muxer for WindowsFragmentedM4SMuxer {
    type Config = WindowsFragmentedM4SMuxerConfig;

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
        let video_config =
            video_config.ok_or_else(|| anyhow!("invariant: video config expected"))?;

        std::fs::create_dir_all(&output_path)
            .with_context(|| format!("Failed to create segments directory: {output_path:?}"))?;

        let pause = config
            .shared_pause_state
            .unwrap_or_else(|| SharedPauseState::new(pause_flag));

        let mut muxer = Self {
            timed_fragments: config.timed_fragments,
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
            frame_drops: FrameDropTracker::new(
                SharedHealthSender::new(),
                "muxer:windows-fragmented",
            ),
            started: false,
            disk_space_callback: config.disk_space_callback,
            segment_tx: config.segment_tx,
            offload_segment_bookkeeping: config.offload_segment_bookkeeping,
            health_tx: SharedHealthSender::new(),
            finish_wait: config.finish_wait,
            stop_cut: super::core::StopCut::current(),
            d3d_device: config.d3d_device,
        };

        muxer.start_encoder()?;

        Ok(muxer)
    }

    fn stop(&mut self) {
        if let Some(tx) = self
            .state
            .as_ref()
            .and_then(|state| state.video_tx.as_ref())
            && let Err(e) = tx.send(None)
        {
            trace!("Windows M4S encoder channel already closed during stop: {e}");
        }
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        if let Some(mut state) = self.state.take()
            && let Err(error) = finish_segmented_encoder_impl(
                &mut state,
                timestamp,
                "Windows M4S encoder",
                "Failed to finish segmented encoder",
                &self.health_tx,
                self.finish_wait.as_ref(),
            )
        {
            return Ok(Err(error));
        }

        Ok(Ok(()))
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health_tx.set(tx);
        self.frame_drops.health_tx = self.health_tx.clone();
    }
}

impl WindowsFragmentedM4SMuxer {
    fn start_encoder(&mut self) -> anyhow::Result<()> {
        let buffer_size = get_muxer_buffer_size();
        let capacity = queue_capacity(
            self.video_config.width,
            self.video_config.height,
            buffer_size,
        );
        debug!(capacity, "Windows M4S converted screen queue capacity");

        // WGC lends at most four frames. Scaled frames also own a CPU copy, so bound those too.
        let (video_tx, video_rx) = screen_queue::<screen_capture::ScreenFrame>(4);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let encoder_config = SegmentedVideoEncoderConfig {
            segment_duration: self.segment_duration,
            preset: self.preset,
            bpp: self.bpp,
            output_size: self.output_size,
            prefer_videotoolbox_hw_input: false,
            ..Default::default()
        };

        let (raw_w, raw_h) = self
            .output_size
            .unwrap_or((self.video_config.width, self.video_config.height));
        let (out_w, out_h) = (
            cap_media_info::ensure_even(raw_w),
            cap_media_info::ensure_even(raw_h),
        );

        let mut hw_converter = self
            .d3d_device
            .as_ref()
            .filter(|_| !record_zero_copy_disabled())
            .and_then(|device| {
                D3D11Nv12Converter::new(device.clone(), self.video_config, out_w, out_h)
                    .inspect_err(|error| {
                        debug!(
                            ?error,
                            "D3D11 NV12 video processor unavailable, using software screen path"
                        )
                    })
                    .ok()
            });
        let mut encoder = if let Some(converter) = &hw_converter {
            let encoder = unsafe {
                SegmentedVideoEncoder::init_with_timed_fragments_d3d11_hw(
                    self.base_path.clone(),
                    self.video_config,
                    encoder_config,
                    self.timed_fragments,
                    || converter.clone_device_raw(),
                    converter.ring_owner(),
                )
            }?;
            if !encoder.is_d3d11_hw_input() || encoder.output_dimensions() != (out_w, out_h) {
                hw_converter = None;
            }
            encoder
        } else {
            SegmentedVideoEncoder::init_with_timed_fragments(
                self.base_path.clone(),
                self.video_config,
                encoder_config,
                self.timed_fragments,
            )?
        };
        if let Some(callback) = &self.disk_space_callback {
            encoder.set_disk_space_callback(callback.clone());
        }
        if self.offload_segment_bookkeeping
            && let Err(error) = encoder.offload_segment_bookkeeping()
        {
            warn!(%error, "Segment bookkeeping thread unavailable, keeping it on the encoder thread");
        }
        if let Some(tx) = self.segment_tx.take() {
            encoder.set_segment_callback(tx);
        }
        let storage_call = EncoderFinishWait::watch(self.finish_wait.as_ref(), &mut encoder);
        let use_hw_input = Arc::new(AtomicBool::new(hw_converter.is_some()));
        let hw_cancel_guard = hw_converter.as_ref().map(D3D11Nv12Converter::cancel_guard);
        let channel_capacity = if hw_converter.is_some() {
            capacity.clamp(1, HW_CHANNEL_CAPACITY)
        } else {
            capacity
        };
        if hw_converter.is_some() {
            info!(
                input = %format!("{}x{}", self.video_config.width, self.video_config.height),
                output = %format!("{out_w}x{out_h}"),
                "Windows M4S muxer enabled zero-copy D3D11 NV12 GPU recording"
            );
        }
        let encoder = Arc::new(Mutex::new(encoder));
        let encoder_clone = encoder.clone();

        let video_config = self.video_config;
        let health_tx = self.health_tx.clone();
        let base_path = self.base_path.clone();
        let pause_flag = self.pause.flag();
        let stop_cut = self.stop_cut.clone();
        let instant_origin = super::core::InstantScreenOrigin::current();
        let use_hw_for_encode = Arc::clone(&use_hw_input);
        let use_hw_for_convert = Arc::clone(&use_hw_input);

        enum ScreenEncodedFrame {
            Hw(Arc<D3D11Nv12Lease>),
            Cpu(ffmpeg::frame::Video),
        }

        impl ScreenEncodedFrame {
            fn clone_for_repeat(&self) -> Option<Self> {
                match self {
                    Self::Hw(lease) => Some(Self::Hw(Arc::clone(lease))),
                    Self::Cpu(frame) => reference_video_frame(frame).map(Self::Cpu),
                }
            }
        }

        type ConvertedFrame = (Result<ScreenEncodedFrame, ::windows::core::Error>, u128);
        let encode = move |video_rx: Receiver<Option<((), Duration)>>,
                           pixels: Receiver<ConvertedFrame>| {
            let _hw_cancel_guard = hw_cancel_guard;
            cap_mediafoundation_utils::thread_init();

            if ready_tx.send(Ok(())).is_err() {
                return Err(anyhow!("Failed to send ready signal - receiver dropped"));
            }

            let mut pacer = FramePacer::new(video_config.fps()).stopping_at(stop_cut);
            let mut last_frame: Option<ScreenEncodedFrame> = None;
            let mut first_timestamp: Option<Duration> = None;

            let mut slow_convert_count = 0u32;
            let mut slow_encode_count = 0u32;
            let mut total_frames = 0u64;
            let mut duplicated_frames = 0u64;
            let mut disk_monitor = DiskSpaceMonitor::new();
            if let Some(storage_call) = storage_call {
                disk_monitor.report_query_to(storage_call);
            }
            let mut disk_exhausted = false;
            const SLOW_THRESHOLD_MS: u128 = 5;
            let encode_failures = Cell::new(0u64);
            let encode_drops = RefCell::new(FrameDropTracker::new(
                health_tx.clone(),
                "encoder:windows-fragmented",
            ));

            let normalize_timestamp = |ts: Duration, first: &mut Option<Duration>| -> Duration {
                if let Some(first_ts) = *first {
                    ts.checked_sub(first_ts).unwrap_or(Duration::ZERO)
                } else {
                    *first = Some(ts);
                    if let Some(origin) = &instant_origin {
                        origin.converted(ts);
                    }
                    Duration::ZERO
                }
            };

            let encode_frame_fn = |screen_frame: ScreenEncodedFrame,
                                   timestamp: Duration,
                                   slow_encode_count: &mut u32,
                                   total_frames: &mut u64,
                                   encoder: &Arc<Mutex<SegmentedVideoEncoder>>|
             -> anyhow::Result<()> {
                let encode_start = std::time::Instant::now();

                let encoded = match encoder.lock() {
                    Ok(mut enc) => match (screen_frame, enc.is_d3d11_hw_input()) {
                        (ScreenEncodedFrame::Hw(lease), true) => {
                            let result = unsafe {
                                enc.queue_hw_d3d11_texture(
                                    lease.device_ptr(),
                                    lease.texture_ptr(),
                                    Box::new(lease),
                                    timestamp,
                                )
                            };
                            let ok = report_encode_result(
                                &mut enc,
                                result,
                                &encode_failures,
                                &encode_drops,
                                &health_tx,
                                "screen",
                            );
                            if !enc.is_d3d11_hw_input() {
                                use_hw_for_encode.store(false, Ordering::Release);
                            }
                            ok
                        }
                        (ScreenEncodedFrame::Hw(lease), false) => {
                            use_hw_for_encode.store(false, Ordering::Release);
                            match lease.download_to_nv12_frame() {
                                Ok(nv12) => {
                                    let result = enc.queue_frame(nv12, timestamp);
                                    report_encode_result(
                                        &mut enc,
                                        result,
                                        &encode_failures,
                                        &encode_drops,
                                        &health_tx,
                                        "screen",
                                    )
                                }
                                Err(error) => {
                                    warn!(
                                        ?error,
                                        "Failed to download in-flight D3D11 frame after software fallback"
                                    );
                                    encode_drops.borrow_mut().record_drop();
                                    false
                                }
                            }
                        }
                        (ScreenEncodedFrame::Cpu(cpu), true) => {
                            if enc.fallback_from_d3d11_to_software() {
                                use_hw_for_encode.store(false, Ordering::Release);
                                let result = enc.queue_frame(cpu, timestamp);
                                report_encode_result(
                                    &mut enc,
                                    result,
                                    &encode_failures,
                                    &encode_drops,
                                    &health_tx,
                                    "screen",
                                )
                            } else {
                                warn!(
                                    "Received software screen frame while D3D11 encoder has no available software fallback"
                                );
                                encode_drops.borrow_mut().record_drop();
                                return Err(anyhow!(
                                    "D3D11 hardware screen recording failed and software fallback encoder could not open"
                                ));
                            }
                        }
                        (ScreenEncodedFrame::Cpu(cpu), false) => {
                            let result = enc.queue_frame(cpu, timestamp);
                            report_encode_result(
                                &mut enc,
                                result,
                                &encode_failures,
                                &encode_drops,
                                &health_tx,
                                "screen",
                            )
                        }
                    },
                    Err(_) => {
                        return Err(anyhow!(
                            "Encoder mutex poisoned - all subsequent frames would be lost"
                        ));
                    }
                };

                let encode_elapsed_ms = encode_start.elapsed().as_millis();

                if encode_elapsed_ms > SLOW_THRESHOLD_MS {
                    *slow_encode_count += 1;
                    if *slow_encode_count <= 5 || slow_encode_count.is_multiple_of(100) {
                        debug!(
                            elapsed_ms = encode_elapsed_ms,
                            count = *slow_encode_count,
                            "encoder.queue_frame exceeded {}ms threshold",
                            SLOW_THRESHOLD_MS
                        );
                    }
                }

                if encoded {
                    *total_frames += 1;
                }
                Ok(())
            };

            loop {
                if matches!(
                    disk_monitor.poll(&base_path, &health_tx),
                    super::core::DiskSpacePollResult::Exhausted { .. }
                        | super::core::DiskSpacePollResult::Stopped
                ) {
                    disk_exhausted = true;
                }
                if disk_exhausted {
                    break;
                }

                let (screen_frame, timestamp) = match pacer.next(&video_rx, &pause_flag) {
                    Paced::Frame((), ts) => {
                        let (frame, convert_elapsed_ms) = pixels
                            .recv()
                            .context("Screen conversion stopped before supplying its pixels")?;
                        if convert_elapsed_ms > SLOW_THRESHOLD_MS {
                            slow_convert_count += 1;
                            if slow_convert_count <= 5 || slow_convert_count.is_multiple_of(100) {
                                debug!(
                                    elapsed_ms = convert_elapsed_ms,
                                    count = slow_convert_count,
                                    "D3D11 frame conversion exceeded {}ms threshold",
                                    SLOW_THRESHOLD_MS
                                );
                            }
                        }

                        match frame {
                            Ok(screen_frame) => {
                                last_frame = screen_frame.clone_for_repeat();
                                (Some(screen_frame), ts)
                            }
                            Err(e) => {
                                warn!("Failed to convert D3D11 frame: {e:?}");
                                duplicated_frames += 1;
                                (
                                    last_frame
                                        .as_ref()
                                        .and_then(ScreenEncodedFrame::clone_for_repeat),
                                    ts,
                                )
                            }
                        }
                    }
                    Paced::Repeat(ts) => {
                        let Some(f) = &last_frame else {
                            continue;
                        };
                        duplicated_frames += 1;
                        (f.clone_for_repeat(), ts)
                    }
                    Paced::End => {
                        let mut drained = 0u64;
                        let drain_start = std::time::Instant::now();
                        let drain_timeout = Duration::from_millis(500);

                        loop {
                            match video_rx.recv_timeout(Duration::from_millis(10)) {
                                Ok(Some(((), ts))) => {
                                    if let (Ok(f), _) = pixels
                                        .recv()
                                        .context("Screen conversion stopped while draining")?
                                    {
                                        let normalized_ts =
                                            normalize_timestamp(ts, &mut first_timestamp);
                                        if let Err(e) = encode_frame_fn(
                                            f,
                                            normalized_ts,
                                            &mut slow_encode_count,
                                            &mut total_frames,
                                            &encoder_clone,
                                        ) {
                                            warn!("Failed to encode drained frame: {e}");
                                            break;
                                        }
                                        drained += 1;
                                    }
                                }
                                Ok(None) => break,
                                Err(RecvTimeoutError::Timeout) => {
                                    if drain_start.elapsed() > drain_timeout {
                                        break;
                                    }
                                }
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                        }

                        if drained > 0 {
                            debug!(drained = drained, "Drained remaining frames before exit");
                        }
                        break;
                    }
                };

                let Some(screen_frame) = screen_frame else {
                    continue;
                };

                let normalized_ts = normalize_timestamp(timestamp, &mut first_timestamp);
                if let Err(e) = encode_frame_fn(
                    screen_frame,
                    normalized_ts,
                    &mut slow_encode_count,
                    &mut total_frames,
                    &encoder_clone,
                ) {
                    error!(%e, "Windows M4S encoder stopping due to unrecoverable error");
                    return Err(e);
                }
            }

            if total_frames > 0 {
                debug!(
                    total_frames = total_frames,
                    duplicated_frames = duplicated_frames,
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
                    "Windows M4S encoder timing summary (using SegmentedVideoEncoder)"
                );
            }

            Ok(())
        };
        let encoder_handle = std::thread::Builder::new()
            .name("win-m4s-screen-converter".to_owned())
            .spawn(move || {
                const MAX_CONSECUTIVE_GPU_CONVERT_FAILURES: u32 = 3;
                cap_mediafoundation_utils::thread_init();
                let mut hw_converter = hw_converter;
                let mut consecutive_gpu_failures = 0u32;
                convert_before_encoding(
                    video_rx,
                    channel_capacity,
                    |frame| {
                        let start = std::time::Instant::now();
                        let converted = if use_hw_for_convert.load(Ordering::Acquire)
                            && let Some(converter) = hw_converter.as_mut()
                        {
                            match converter.convert_texture(frame.texture()) {
                                Ok(ConvertOutcome::Hw(lease)) => {
                                    consecutive_gpu_failures = 0;
                                    Ok(ScreenEncodedFrame::Hw(lease))
                                }
                                Ok(ConvertOutcome::ForeignDevice) => match frame.as_ffmpeg() {
                                    Ok(cpu) => {
                                        if converter.device_is_healthy()
                                            && let Ok(lease) = converter.upload_cpu_frame(&cpu)
                                        {
                                            consecutive_gpu_failures = 0;
                                            Ok(ScreenEncodedFrame::Hw(lease))
                                        } else {
                                            use_hw_for_convert.store(false, Ordering::Release);
                                            Ok(ScreenEncodedFrame::Cpu(cpu))
                                        }
                                    }
                                    Err(err) => Err(err),
                                },
                                Err(err) => {
                                    consecutive_gpu_failures =
                                        consecutive_gpu_failures.saturating_add(1);
                                    let starved = err.code() == RING_STARVED_HRESULT;
                                    let healthy = converter.device_is_healthy();
                                    if starved
                                        || !healthy
                                        || consecutive_gpu_failures
                                            >= MAX_CONSECUTIVE_GPU_CONVERT_FAILURES
                                    {
                                        warn!(
                                            ?err,
                                            starved,
                                            healthy,
                                            failures = consecutive_gpu_failures,
                                            "Disabling D3D11 zero-copy screen conversion; switching to software fallback"
                                        );
                                        use_hw_for_convert.store(false, Ordering::Release);
                                        frame.as_ffmpeg().map(ScreenEncodedFrame::Cpu)
                                    } else {
                                        Err(err)
                                    }
                                }
                            }
                        } else {
                            frame.as_ffmpeg().map(ScreenEncodedFrame::Cpu)
                        };
                        (converted, start.elapsed().as_millis())
                    },
                    encode,
                )?
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("Windows M4S encoder thread ended unexpectedly"))??;

        self.state = Some(EncoderState {
            video_tx: Some(video_tx),
            encoder,
            encoder_handle: Some(encoder_handle),
        });

        self.started = true;

        info!(
            path = %self.base_path.display(),
            "Started Windows M4S fragmented video encoder"
        );

        Ok(())
    }
}

impl VideoMuxer for WindowsFragmentedM4SMuxer {
    type VideoFrame = screen_capture::VideoFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        let Some(adjusted_timestamp) = self.pause.adjust(timestamp)? else {
            return Ok(());
        };

        if let Some(tx) = self
            .state
            .as_ref()
            .and_then(|state| state.video_tx.as_ref())
        {
            if tx.send(Some((frame.frame, adjusted_timestamp)))? {
                self.frame_drops.record_drop();
            } else {
                self.frame_drops.record_frame();
            }
        }

        Ok(())
    }
}

impl AudioMuxer for WindowsFragmentedM4SMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> anyhow::Result<()> {
        Ok(())
    }
}

struct CameraEncoderState {
    video_tx: SyncSender<Option<(NativeCameraFrame, Duration)>>,
    encoder: Arc<Mutex<SegmentedVideoEncoder>>,
    encoder_handle: Option<JoinHandle<anyhow::Result<()>>>,
}

pub struct WindowsFragmentedM4SCameraMuxer {
    base_path: PathBuf,
    video_config: VideoInfo,
    segment_duration: Duration,
    preset: H264Preset,
    bpp: f32,
    output_size: Option<(u32, u32)>,
    state: Option<CameraEncoderState>,
    pause: SharedPauseState,
    frame_drops: FrameDropTracker,
    started: bool,
    disk_space_callback: Option<DiskSpaceCallback>,
    offload_segment_bookkeeping: bool,
    health_tx: SharedHealthSender,
    finish_wait: Option<EncoderFinishWait>,
    stop_cut: Option<super::core::StopCut>,
}

pub struct WindowsFragmentedM4SCameraMuxerConfig {
    pub segment_duration: Duration,
    pub preset: H264Preset,
    pub bpp: f32,
    pub output_size: Option<(u32, u32)>,
    pub shared_pause_state: Option<SharedPauseState>,
    pub disk_space_callback: Option<DiskSpaceCallback>,
    pub finish_wait: Option<EncoderFinishWait>,
    pub offload_segment_bookkeeping: bool,
}

impl Default for WindowsFragmentedM4SCameraMuxerConfig {
    fn default() -> Self {
        Self {
            segment_duration: Duration::from_secs(3),
            preset: H264Preset::Ultrafast,
            bpp: H264EncoderBuilder::QUALITY_BPP,
            output_size: None,
            shared_pause_state: None,
            disk_space_callback: None,
            finish_wait: None,
            offload_segment_bookkeeping: false,
        }
    }
}

impl Muxer for WindowsFragmentedM4SCameraMuxer {
    type Config = WindowsFragmentedM4SCameraMuxerConfig;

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
        let video_config =
            video_config.ok_or_else(|| anyhow!("invariant: video config expected for camera"))?;

        std::fs::create_dir_all(&output_path).with_context(|| {
            format!("Failed to create camera segments directory: {output_path:?}")
        })?;

        let pause = config
            .shared_pause_state
            .unwrap_or_else(|| SharedPauseState::new(pause_flag));

        let mut muxer = Self {
            base_path: output_path,
            video_config,
            segment_duration: config.segment_duration,
            preset: config.preset,
            bpp: config.bpp,
            output_size: config.output_size,
            state: None,
            pause,
            frame_drops: FrameDropTracker::new(
                SharedHealthSender::new(),
                "muxer:windows-fragmented-camera",
            ),
            started: false,
            disk_space_callback: config.disk_space_callback,
            offload_segment_bookkeeping: config.offload_segment_bookkeeping,
            health_tx: SharedHealthSender::new(),
            finish_wait: config.finish_wait,
            stop_cut: super::core::StopCut::current(),
        };

        muxer.start_encoder()?;

        Ok(muxer)
    }

    fn stop(&mut self) {
        if let Some(state) = &self.state
            && let Err(e) = state.video_tx.send(None)
        {
            trace!("Windows M4S camera encoder channel already closed during stop: {e}");
        }
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        if let Some(mut state) = self.state.take()
            && let Err(error) = finish_segmented_encoder_impl(
                &mut state,
                timestamp,
                "Windows M4S camera encoder",
                "Failed to finish camera segmented encoder",
                &self.health_tx,
                self.finish_wait.as_ref(),
            )
        {
            return Ok(Err(error));
        }

        Ok(Ok(()))
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health_tx.set(tx);
        self.frame_drops.health_tx = self.health_tx.clone();
    }
}

impl WindowsFragmentedM4SCameraMuxer {
    fn normalize_video_config_for_frame(&mut self, frame: &NativeCameraFrame) {
        let mut updated = false;

        let desired_pixel_format = match frame.pixel_format {
            cap_camera_windows::PixelFormat::UYVY422 => Pixel::YUYV422,
            _ => self.video_config.pixel_format,
        };

        if desired_pixel_format != self.video_config.pixel_format {
            self.video_config.pixel_format = desired_pixel_format;
            updated = true;
        }

        if frame.width != self.video_config.width {
            self.video_config.width = frame.width;
            updated = true;
        }

        if frame.height != self.video_config.height {
            self.video_config.height = frame.height;
            updated = true;
        }

        if updated {
            info!(
                width = self.video_config.width,
                height = self.video_config.height,
                pixel_format = ?self.video_config.pixel_format,
                "Adjusted camera video config to match native frame"
            );
        }
    }

    fn ensure_encoder_started(&mut self, frame: &NativeCameraFrame) -> anyhow::Result<()> {
        if self.started {
            return Ok(());
        }

        self.normalize_video_config_for_frame(frame);
        self.start_encoder()
    }

    fn start_encoder(&mut self) -> anyhow::Result<()> {
        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "Windows M4S camera muxer encoder channel buffer size"
        );

        let (video_tx, video_rx) =
            sync_channel::<Option<(NativeCameraFrame, Duration)>>(buffer_size);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let encoder_config = SegmentedVideoEncoderConfig {
            segment_duration: self.segment_duration,
            preset: self.preset,
            bpp: self.bpp,
            output_size: self.output_size,
            prefer_videotoolbox_hw_input: false,
            ..Default::default()
        };

        let mut encoder = SegmentedVideoEncoder::init_with_timed_fragments(
            self.base_path.clone(),
            self.video_config,
            encoder_config,
            true,
        )?;
        if let Some(callback) = &self.disk_space_callback {
            encoder.set_disk_space_callback(callback.clone());
        }
        if self.offload_segment_bookkeeping
            && let Err(error) = encoder.offload_segment_bookkeeping()
        {
            warn!(%error, "Camera segment bookkeeping thread unavailable, keeping it on the encoder thread");
        }
        let storage_call = EncoderFinishWait::watch(self.finish_wait.as_ref(), &mut encoder);
        let encoder = Arc::new(Mutex::new(encoder));
        let encoder_clone = encoder.clone();

        let video_config = self.video_config;
        let health_tx = self.health_tx.clone();
        let base_path = self.base_path.clone();
        let pause_flag = self.pause.flag();
        let stop_cut = self.stop_cut.clone();
        let encoder_handle = std::thread::Builder::new()
            .name("win-m4s-camera-segment-encoder".to_string())
            .spawn(move || {
                cap_mediafoundation_utils::thread_init();

                if ready_tx.send(Ok(())).is_err() {
                    return Err(anyhow!(
                        "Failed to send ready signal - camera receiver dropped"
                    ));
                }

                let mut pacer = FramePacer::new(video_config.fps()).stopping_at(stop_cut);
                let mut last_frame: Option<NativeCameraFrame> = None;
                let mut first_timestamp: Option<Duration> = None;

                let mut slow_convert_count = 0u32;
                let mut slow_encode_count = 0u32;
                let mut total_frames = 0u64;
                let mut duplicated_frames = 0u64;
                let mut disk_monitor = DiskSpaceMonitor::new();
                if let Some(storage_call) = storage_call {
                    disk_monitor.report_query_to(storage_call);
                }
                let mut disk_exhausted = false;
                let mut mjpeg_decoder = MjpegDecoder::default();
                const SLOW_THRESHOLD_MS: u128 = 5;
                let encode_failures = Cell::new(0u64);
                let encode_drops = RefCell::new(FrameDropTracker::new(
                    health_tx.clone(),
                    "encoder:windows-fragmented-camera",
                ));

                let normalize_timestamp =
                    |ts: Duration, first: &mut Option<Duration>| -> Duration {
                        if let Some(first_ts) = *first {
                            ts.checked_sub(first_ts).unwrap_or(Duration::ZERO)
                        } else {
                            *first = Some(ts);
                            Duration::ZERO
                        }
                    };

                let encode_camera_frame_fn =
                    |camera_frame: &NativeCameraFrame,
                     timestamp: Duration,
                     slow_convert_count: &mut u32,
                     slow_encode_count: &mut u32,
                     total_frames: &mut u64,
                     encoder: &Arc<Mutex<SegmentedVideoEncoder>>,
                     mjpeg_decoder: &mut MjpegDecoder|
                     -> anyhow::Result<()> {
                        let convert_start = std::time::Instant::now();
                        let ffmpeg_frame_result = camera_frame_to_ffmpeg(camera_frame, mjpeg_decoder);
                        let convert_elapsed_ms = convert_start.elapsed().as_millis();

                        if convert_elapsed_ms > SLOW_THRESHOLD_MS {
                            *slow_convert_count += 1;
                            if *slow_convert_count <= 5 || slow_convert_count.is_multiple_of(100) {
                                debug!(
                                    elapsed_ms = convert_elapsed_ms,
                                    count = *slow_convert_count,
                                    "Camera frame conversion exceeded {}ms threshold",
                                    SLOW_THRESHOLD_MS
                                );
                            }
                        }

                        let encoded = match ffmpeg_frame_result {
                            Ok(ffmpeg_frame) => {
                                let encode_start = std::time::Instant::now();

                                let encoded = match encoder.lock() {
                                    Ok(mut enc) => {
                                        let result = enc.queue_frame(ffmpeg_frame, timestamp);
                                        report_encode_result(
                                            &mut enc,
                                            result,
                                            &encode_failures,
                                            &encode_drops,
                                            &health_tx,
                                            "camera",
                                        )
                                    }
                                    Err(_) => {
                                        return Err(anyhow!(
                                            "Camera encoder mutex poisoned - all subsequent frames would be lost"
                                        ));
                                    }
                                };

                                let encode_elapsed_ms = encode_start.elapsed().as_millis();

                                if encode_elapsed_ms > SLOW_THRESHOLD_MS {
                                    *slow_encode_count += 1;
                                    if *slow_encode_count <= 5
                                        || slow_encode_count.is_multiple_of(100)
                                    {
                                        debug!(
                                            elapsed_ms = encode_elapsed_ms,
                                            count = *slow_encode_count,
                                            "Camera encoder.queue_frame exceeded {}ms threshold",
                                            SLOW_THRESHOLD_MS
                                        );
                                    }
                                }
                                encoded
                            }
                            Err(e) => {
                                warn!("Failed to convert camera frame: {e:?}");
                                false
                            }
                        };

                        if encoded {
                            *total_frames += 1;
                        }
                        Ok(())
                    };

                loop {
                    if matches!(
                        disk_monitor.poll(&base_path, &health_tx),
                        super::core::DiskSpacePollResult::Exhausted { .. }
                            | super::core::DiskSpacePollResult::Stopped
                    ) {
                        disk_exhausted = true;
                    }
                    if disk_exhausted {
                        break;
                    }

                    let (camera_frame, timestamp) = match pacer.next(&video_rx, &pause_flag) {
                        Paced::Frame(frame, ts) => {
                            last_frame = Some(frame.clone());
                            (frame, ts)
                        }
                        Paced::Repeat(ts) => {
                            let Some(frame) = &last_frame else {
                                continue;
                            };
                            duplicated_frames += 1;
                            (frame.clone(), ts)
                        }
                        Paced::End => {
                            let mut drained = 0u64;
                            let drain_start = std::time::Instant::now();
                            let drain_timeout = Duration::from_millis(500);

                            loop {
                                match video_rx.recv_timeout(Duration::from_millis(10)) {
                                    Ok(Some((frame, ts))) => {
                                        let normalized_ts =
                                            normalize_timestamp(ts, &mut first_timestamp);
                                        if let Err(e) = encode_camera_frame_fn(
                                            &frame,
                                            normalized_ts,
                                            &mut slow_convert_count,
                                            &mut slow_encode_count,
                                            &mut total_frames,
                                            &encoder_clone,
                                            &mut mjpeg_decoder,
                                        ) {
                                            warn!("Failed to encode drained camera frame: {e}");
                                            break;
                                        }
                                        drained += 1;
                                    }
                                    Ok(None) => break,
                                    Err(RecvTimeoutError::Timeout) => {
                                        if drain_start.elapsed() > drain_timeout {
                                            break;
                                        }
                                    }
                                    Err(RecvTimeoutError::Disconnected) => break,
                                }
                            }

                            if drained > 0 {
                                debug!(
                                    drained = drained,
                                    "Drained remaining camera frames before exit"
                                );
                            }
                            break;
                        }
                    };

                    let normalized_ts = normalize_timestamp(timestamp, &mut first_timestamp);
                    if let Err(e) = encode_camera_frame_fn(
                        &camera_frame,
                        normalized_ts,
                        &mut slow_convert_count,
                        &mut slow_encode_count,
                        &mut total_frames,
                        &encoder_clone,
                        &mut mjpeg_decoder,
                    ) {
                        error!("Camera encoder mutex poisoned - encoder thread likely panicked, stopping");
                        return Err(e);
                    }
                }

                if total_frames > 0 {
                    debug!(
                        total_frames = total_frames,
                        duplicated_frames = duplicated_frames,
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
                        "Windows M4S camera encoder timing summary"
                    );
                }

                Ok(())
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("Windows M4S camera encoder thread ended unexpectedly"))??;

        self.state = Some(CameraEncoderState {
            video_tx,
            encoder,
            encoder_handle: Some(encoder_handle),
        });

        self.started = true;

        info!(
            path = %self.base_path.display(),
            "Started Windows M4S fragmented camera encoder"
        );

        Ok(())
    }
}

impl VideoMuxer for WindowsFragmentedM4SCameraMuxer {
    type VideoFrame = NativeCameraFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        let Some(adjusted_timestamp) = self.pause.adjust(timestamp)? else {
            return Ok(());
        };

        self.ensure_encoder_started(&frame)?;

        if let Some(state) = &self.state {
            match state.video_tx.send(Some((frame, adjusted_timestamp))) {
                Ok(()) => {
                    self.frame_drops.record_frame();
                }
                Err(_) => {
                    return Err(anyhow!("Windows M4S camera encoder channel disconnected"));
                }
            }
        }

        Ok(())
    }
}

impl AudioMuxer for WindowsFragmentedM4SCameraMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EncoderFinishWait, FinishableEncoderState, SharedHealthSender,
        finish_segmented_encoder_impl, reference_video_frame,
    };
    use std::{thread::JoinHandle, time::Duration};

    struct ExitedEncoder(Option<JoinHandle<anyhow::Result<()>>>);

    impl FinishableEncoderState for ExitedEncoder {
        fn close_channel(&mut self, _: &str) {}

        fn take_handle(&mut self) -> Option<JoinHandle<anyhow::Result<()>>> {
            self.0.take()
        }

        fn finish_encoder(
            &self,
            _: Duration,
            _: &str,
            _: &SharedHealthSender,
            _: Duration,
        ) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn late_stop_still_ends_promptly_when_the_encoder_thread_died() {
        let wait = EncoderFinishWait::default();
        wait.wait_without_limit();
        assert_eq!(EncoderFinishWait::limit(Some(&wait)), Duration::MAX);
        let failed = std::thread::spawn(|| Err(anyhow::anyhow!("encoder failed")));
        let panicked = std::thread::spawn(|| -> anyhow::Result<()> { panic!("encoder panicked") });
        for (thread, expected) in [(failed, "encoder failed"), (panicked, "panicked")] {
            let started = std::time::Instant::now();
            let error = finish_segmented_encoder_impl(
                &mut ExitedEncoder(Some(thread)),
                Duration::ZERO,
                "test encoder",
                "Failed to finish test encoder",
                &SharedHealthSender::new(),
                Some(&wait),
            )
            .expect_err("an encoder thread that died must fail the finish");
            assert!(started.elapsed() < Duration::from_secs(2));
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn instant_fragment_frames_reuse_reference_counted_pixels() {
        let mut original = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 16, 12);
        original.set_pts(Some(91));
        original.data_mut(0)[0] = 63;
        let retained = reference_video_frame(&original).unwrap();
        let replay = reference_video_frame(&retained).unwrap();

        assert_eq!(retained.data(0).as_ptr(), original.data(0).as_ptr());
        assert_eq!(replay.data(0).as_ptr(), original.data(0).as_ptr());
        assert_eq!(replay.pts(), Some(91));
        let buffer = unsafe { (*original.as_ptr()).buf[0] };
        assert_eq!(unsafe { ffmpeg::ffi::av_buffer_get_ref_count(buffer) }, 3);

        drop(original);
        drop(retained);

        assert_eq!(replay.data(0)[0], 63);
    }
}
