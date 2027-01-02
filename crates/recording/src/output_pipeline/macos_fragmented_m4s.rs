use super::core::{
    BlockingThreadFinish, DiskSpaceMonitor, HealthSender, InstantVideoFinish, PipelineHealthEvent,
    SharedHealthSender, combine_finish_errors, frame_timing_log_threshold_ms,
    wait_for_blocking_thread_finish,
};
use super::macos_frame_convert::{FramePool, fill_frame_from_sample_buf};
use crate::{
    AudioFrame, AudioMuxer, Muxer, SharedPauseState, TaskPool, VideoMuxer,
    output_pipeline::NativeCameraFrame,
    screen_capture::{
        self,
        frame_accounting::{
            EncoderBacklog, EncoderFallbackTrigger, LossWindow, ScreenFrameAccounting,
            ScreenFrameTotals,
        },
    },
};
use anyhow::{Context, anyhow};
use cap_enc_ffmpeg::StorageStalled;
use cap_enc_ffmpeg::h264::{H264EncoderBuilder, H264Preset, VideoEncoderChoice};
use cap_enc_ffmpeg::segmented_stream::{
    DiskSpaceCallback, SegmentCompletedEvent, SegmentedVideoEncoder, SegmentedVideoEncoderConfig,
    SoftwareSwitch,
};
use cap_media_info::{AudioInfo, VideoInfo};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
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
                        "M4S muxer frame drop rate exceeds 5% threshold"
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
                        "M4S muxer frame stats"
                    );
                }
            }
            self.drops_in_window = 0;
            self.frames_in_window = 0;
            self.last_check = std::time::Instant::now();
        }
    }
}

/// Logs the first encode failures, then every 300th, and reports a switch to
/// the software encoder. Once the hardware encoder has stopped and nothing
/// could replace it every later frame fails, so this ends the encoder thread
/// and the recording fails instead of running on without video.
fn handle_encode_result(
    encoder: &mut SegmentedVideoEncoder,
    result: anyhow::Result<()>,
    failures: &mut u64,
    health_tx: &SharedHealthSender,
    track: &'static str,
) -> anyhow::Result<()> {
    if let Err(error) = result {
        *failures += 1;
        if *failures <= 3 || failures.is_multiple_of(300) {
            warn!(
                track,
                failures = *failures,
                "Failed to encode frame: {error:#}"
            );
        }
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
    if let Some((failed_encoder, error)) = encoder.unrecovered_encoder_failure() {
        error!(
            track,
            failed_encoder, %error, "Video encoder stopped working and could not be replaced"
        );
        return Err(anyhow!(
            "The {failed_encoder} video encoder stopped working ({error}) and no software encoder could replace it"
        ));
    }
    Ok(())
}

fn record_encode(
    origin: &mut Option<Arc<super::core::InstantScreenOrigin>>,
    timestamp: Duration,
    accounting: Option<&ScreenFrameAccounting>,
    repeat: bool,
    encoded: bool,
    encoder: &SegmentedVideoEncoder,
) {
    if encoded && let Some(origin) = origin.take() {
        origin.converted(timestamp);
    }
    if let Some(accounting) = accounting {
        accounting.record_encoded(repeat, encoded, Some(encoder.packets_written()));
        accounting.record_writer_lost(encoder.packets_lost());
    }
}

fn report_frame_loss(
    accounting: &ScreenFrameAccounting,
    window: &mut LossWindow,
    health_tx: &SharedHealthSender,
) {
    if let Some(lost) = window.observe(std::time::Instant::now(), accounting.totals()) {
        warn_frame_loss(lost, health_tx);
    }
}

fn warn_frame_loss(lost: ScreenFrameTotals, health_tx: &SharedHealthSender) {
    warn!(
        displayed = lost.displayed,
        lost = lost.lost(),
        lost_pct = format!("{:.1}%", lost.lost_pct()),
        lost_in_capture = lost.lost_in_capture,
        lost_before_encoder = lost.lost_before_encoder,
        lost_in_encoder = lost.lost_in_encoder,
        "Screen recording is losing frames"
    );
    health_tx.emit(PipelineHealthEvent::FramesLost {
        source: "screen".to_string(),
        displayed: lost.displayed,
        lost_in_capture: lost.lost_in_capture,
        lost_before_encoder: lost.lost_before_encoder,
        lost_in_encoder: lost.lost_in_encoder,
    });
}

/// Only for a hardware recording past the estimated ceiling: the muxer side
/// decides once that the encoder is losing frames, the encoder thread then
/// switches to the software encoder where the next segment starts.
struct EncoderFallbackWatch {
    trigger: EncoderFallbackTrigger,
    link: Arc<EncoderFallbackLink>,
}

#[derive(Default)]
struct EncoderFallbackLink {
    backlog: EncoderBacklog,
    request: Mutex<Option<ScreenFrameTotals>>,
}

fn arm_encoder_fallback(
    link: &EncoderFallbackLink,
    encoder: &mut SegmentedVideoEncoder,
    armed_by: &mut Option<ScreenFrameTotals>,
) {
    if armed_by.is_some() {
        return;
    }
    let requested = link
        .request
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(window) = requested
        && encoder.request_software_switch()
    {
        *armed_by = Some(window);
    }
}

fn report_encoder_fallback(
    link: &EncoderFallbackLink,
    encoder: &mut SegmentedVideoEncoder,
    armed_by: Option<&ScreenFrameTotals>,
    accounting: Option<&ScreenFrameAccounting>,
    health_tx: &SharedHealthSender,
) {
    link.backlog.set_in_codec(encoder.frames_in_codec());
    match encoder.take_software_switch() {
        Some(SoftwareSwitch::Switched {
            from,
            to,
            hardware_tail_loss,
        }) => {
            if let Some(accounting) = accounting {
                accounting.record_switched_to_software();
            }
            if let Some(loss) = hardware_tail_loss {
                if let Some(accounting) = accounting {
                    accounting.record_lost_at_handover(loss.frames);
                }
                warn!(
                    encoder = %from,
                    error = %loss.error,
                    frames = loss.frames,
                    "Frames the hardware encoder held at the switch to the software encoder were lost"
                );
                health_tx.emit(PipelineHealthEvent::EncoderTailLost {
                    encoder: from.clone(),
                });
            }
            let window = armed_by.copied().unwrap_or_default();
            warn!(
                from = %from,
                to = %to,
                displayed = window.displayed,
                lost_to_encoder = window.lost(),
                lost_pct = format!("{:.1}%", window.lost_pct()),
                "Hardware video encoder is losing frames; switched to the software encoder for the rest of the recording"
            );
            health_tx.emit(PipelineHealthEvent::EncoderRebuilt {
                backend: to,
                attempt: 1,
            });
        }
        Some(SoftwareSwitch::Failed { encoder, error }) => {
            warn!(
                encoder = %encoder,
                %error,
                "Hardware video encoder is losing frames; the software encoder could not be opened, staying on hardware"
            );
        }
        None => {}
    }
}

fn log_frame_totals(accounting: &ScreenFrameAccounting, path: &std::path::Path) {
    let totals = accounting.totals();
    info!(
        path = %path.display(),
        displayed = totals.displayed,
        delivered = totals.delivered,
        handed_to_encoder = totals.handed_to_encoder,
        written = totals.written,
        lost = totals.lost(),
        lost_pct = format!("{:.2}%", totals.lost_pct()),
        lost_in_capture = totals.lost_in_capture,
        lost_before_encoder = totals.lost_before_encoder,
        lost_in_encoder = totals.lost_in_encoder,
        "Screen frame accounting"
    );
}

fn finish_encoder_thread(
    handle: JoinHandle<anyhow::Result<()>>,
    label: &str,
) -> BlockingThreadFinish {
    wait_for_blocking_thread_finish(handle, Duration::from_secs(5), label)
}

fn finish_segmented_encoder(
    mut state: EncoderState,
    timestamp: Duration,
    thread_label: &str,
    finish_label: &str,
    health_tx: &SharedHealthSender,
    instant_finish: Option<&InstantVideoFinish>,
) -> anyhow::Result<()> {
    if let Err(error) = state.video_tx.send(None) {
        trace!("{thread_label} channel already closed during finish: {error}");
    }

    let thread_result = state
        .encoder_handle
        .take()
        .map(|handle| finish_encoder_thread(handle, thread_label))
        .unwrap_or(BlockingThreadFinish::Clean);

    let thread_error = encoder_join_result(thread_result, state.instant_content.as_deref())?;

    let finalize_error = match state.encoder.lock() {
        Ok(mut encoder) => {
            let result = if let Some(finish) = instant_finish
                && thread_error.is_none()
            {
                let claimed = finish.clone();
                let (result, pending) = encoder.finish_with_pending(timestamp, move || {
                    let _ = claimed.writer_claimed(false);
                });
                if let Some(pending) = pending
                    && !pending.media_lost()
                    && let Some(deadline) = finish.writer_claimed(pending.scheduling_delayed())
                {
                    warn!("Instant video finalization is still running after a scheduling delay");
                    pending.wait_while(deadline, || finish.is_waiting())
                } else {
                    result
                }
            } else {
                encoder.finish_with_timestamp(timestamp)
            };
            let result = result.map_err(|error| {
                let message = format!("{finish_label}: {error:#}");
                // A stalled writer may still write the segments, so Stop must see it.
                match std::error::Error::source(&error) {
                    Some(source) if StorageStalled::is_in(source) => {
                        anyhow::Error::new(StorageStalled).context(message)
                    }
                    _ => anyhow!(message),
                }
            });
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
            result.err()
        }
        Err(_) => {
            if let Some(content) = &state.instant_content {
                crate::instant_video::report_incomplete(content);
            }
            Some(anyhow!(
                "{finish_label}: encoder mutex poisoned - recording may be corrupt or incomplete"
            ))
        }
    };

    match (thread_error, finalize_error) {
        (None, None) => Ok(()),
        (Some(error), None) | (None, Some(error)) => Err(error),
        (Some(primary), Some(secondary)) if secondary.chain().any(StorageStalled::is_in) => {
            Err(secondary.context(format!("{primary:#}")))
        }
        (Some(primary), Some(secondary)) => Err(combine_finish_errors(primary, secondary)),
    }
}

fn encoder_join_result(
    result: BlockingThreadFinish,
    content: Option<&std::path::Path>,
) -> anyhow::Result<Option<anyhow::Error>> {
    if !matches!(result, BlockingThreadFinish::Clean)
        && let Some(content) = content
    {
        crate::instant_video::report_incomplete(content);
    }
    match result {
        BlockingThreadFinish::Clean => Ok(None),
        BlockingThreadFinish::Failed(error) => Ok(Some(error)),
        BlockingThreadFinish::TimedOut(error) => Err(error),
    }
}

struct EncoderState {
    instant_content: Option<PathBuf>,
    video_tx: SyncSender<Option<(cidre::arc::R<cidre::cm::SampleBuf>, Duration)>>,
    encoder: Arc<Mutex<SegmentedVideoEncoder>>,
    encoder_handle: Option<JoinHandle<anyhow::Result<()>>>,
}

pub struct MacOSFragmentedM4SMuxer {
    instant_origin: Option<Arc<super::core::InstantScreenOrigin>>,
    instant_writer: Option<Arc<crate::instant_video::Writer>>,
    instant_finish: Option<InstantVideoFinish>,
    last_admitted_timestamp: Option<Duration>,
    retry_timestamp: Option<Duration>,
    timed_fragments: bool,
    base_path: PathBuf,
    video_config: VideoInfo,
    segment_duration: Duration,
    preset: H264Preset,
    bpp: f32,
    output_size: Option<(u32, u32)>,
    video_encoder: VideoEncoderChoice,
    state: Option<EncoderState>,
    pause: SharedPauseState,
    frame_drops: FrameDropTracker,
    started: bool,
    disk_space_callback: Option<DiskSpaceCallback>,
    segment_tx: Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>,
    health_tx: SharedHealthSender,
    frame_accounting: Option<Arc<ScreenFrameAccounting>>,
    encoder_packets: Option<Arc<AtomicU64>>,
    loss_window: LossWindow,
    accounted_first_frame: bool,
    encoder_fallback: Option<EncoderFallbackWatch>,
}

pub struct MacOSFragmentedM4SMuxerConfig {
    pub timed_fragments: bool,
    pub segment_duration: Duration,
    pub preset: H264Preset,
    pub bpp: f32,
    pub video_bitrate: Option<u32>,
    pub output_size: Option<(u32, u32)>,
    pub video_encoder: VideoEncoderChoice,
    pub shared_pause_state: Option<SharedPauseState>,
    pub disk_space_callback: Option<DiskSpaceCallback>,
    pub segment_tx: Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>,
    pub frame_accounting: Option<Arc<ScreenFrameAccounting>>,
}

impl Default for MacOSFragmentedM4SMuxerConfig {
    fn default() -> Self {
        Self {
            timed_fragments: false,
            segment_duration: Duration::from_secs(2),
            preset: H264Preset::Ultrafast,
            bpp: H264EncoderBuilder::QUALITY_BPP,
            video_bitrate: None,
            output_size: None,
            video_encoder: VideoEncoderChoice::Automatic,
            shared_pause_state: None,
            disk_space_callback: None,
            segment_tx: None,
            frame_accounting: None,
        }
    }
}

impl Muxer for MacOSFragmentedM4SMuxer {
    type Config = MacOSFragmentedM4SMuxerConfig;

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
        if let Some(accounting) = &config.frame_accounting {
            accounting.attach();
        }

        Ok(Self {
            instant_origin: super::core::InstantScreenOrigin::current(),
            instant_writer: output_path
                .parent()
                .filter(|_| !config.timed_fragments)
                .map(crate::instant_video::Writer::register)
                .map(Arc::new),
            instant_finish: None,
            last_admitted_timestamp: None,
            retry_timestamp: None,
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
            video_encoder: config.video_encoder,
            state: None,
            pause,
            frame_drops: FrameDropTracker::new(SharedHealthSender::new(), "muxer:macos-fragmented"),
            started: false,
            disk_space_callback: config.disk_space_callback,
            segment_tx: config.segment_tx,
            health_tx: SharedHealthSender::new(),
            frame_accounting: config.frame_accounting,
            encoder_packets: None,
            loss_window: LossWindow::default(),
            accounted_first_frame: false,
            encoder_fallback: None,
        })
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
                        trace!("M4S encoder channel closed during stop retry");
                        return;
                    }
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                }
            }
            warn!("M4S encoder channel still full after retries, finish() will deliver sentinel");
        }
    }

    fn set_instant_video_finish(&mut self, finish: InstantVideoFinish) {
        if !self.timed_fragments {
            self.instant_finish = Some(finish);
        }
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        self.instant_writer = None;
        let result = match self.state.take() {
            Some(state) => finish_segmented_encoder(
                state,
                timestamp,
                "M4S encoder",
                "Failed to finish segmented encoder",
                &self.health_tx,
                self.instant_finish.as_ref(),
            ),
            None => Ok(()),
        };
        if let Some(accounting) = &self.frame_accounting {
            accounting.record_finished(
                self.encoder_packets
                    .as_ref()
                    .map(|packets| packets.load(Ordering::Relaxed)),
            );
            if let Some(lost) = self.loss_window.finish(accounting.totals()) {
                warn_frame_loss(lost, &self.health_tx);
            }
            log_frame_totals(accounting, &self.base_path);
        }

        Ok(result)
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health_tx.set(tx);
        self.frame_drops.health_tx = self.health_tx.clone();
    }
}

impl MacOSFragmentedM4SMuxer {
    fn start_encoder(&mut self) -> anyhow::Result<()> {
        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "M4S muxer encoder channel buffer size"
        );

        let (video_tx, video_rx) =
            sync_channel::<Option<(cidre::arc::R<cidre::cm::SampleBuf>, Duration)>>(buffer_size);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let encoder_config = SegmentedVideoEncoderConfig {
            segment_duration: self.segment_duration,
            preset: self.preset,
            bpp: self.bpp,
            output_size: self.output_size,
            prefer_videotoolbox_hw_input: true,
            video_encoder: self.video_encoder,
        };

        let mut encoder = SegmentedVideoEncoder::init_write_behind(
            self.base_path.clone(),
            self.video_config,
            encoder_config,
            self.timed_fragments,
        )?;
        let instant_writer = self.instant_writer.clone();
        let instant_content = instant_writer
            .as_ref()
            .map(|writer| writer.content().to_owned());
        if let Some(writer) = instant_writer {
            encoder.on_incomplete_video(move || {
                crate::instant_video::report_incomplete(writer.content())
            });
        }
        if let Some(callback) = &self.disk_space_callback {
            encoder.set_disk_space_callback(callback.clone());
        }
        if let Some(tx) = &self.segment_tx {
            encoder.set_segment_callback(tx.clone());
        }
        let hw_input = encoder.is_videotoolbox_hw_input();
        let codec_name = encoder
            .current_encoder()
            .map(|encoder| encoder.codec_name())
            .unwrap_or_default();
        self.encoder_packets = Some(encoder.packets_written_counter());
        if encoder.can_switch_to_software()
            && let Some(accounting) = &self.frame_accounting
        {
            self.encoder_fallback = Some(EncoderFallbackWatch {
                trigger: EncoderFallbackTrigger::new(accounting.capture_buffers()),
                link: Arc::new(EncoderFallbackLink::default()),
            });
        }
        let fallback_link = self
            .encoder_fallback
            .as_ref()
            .map(|watch| watch.link.clone());
        let encoder = Arc::new(Mutex::new(encoder));
        let encoder_clone = encoder.clone();
        let video_config = self.video_config;
        let health_tx = self.health_tx.clone();
        let base_path = self.base_path.clone();
        let frame_accounting = self.frame_accounting.clone();
        let mut instant_origin = self.instant_origin.take();

        let encoder_handle = std::thread::Builder::new()
            .name("m4s-segment-encoder".to_string())
            .spawn(move || {
                let pixel_format = match video_config.pixel_format {
                    cap_media_info::Pixel::NV12 => ffmpeg::format::Pixel::NV12,
                    cap_media_info::Pixel::BGRA => ffmpeg::format::Pixel::BGRA,
                    cap_media_info::Pixel::UYVY422 => ffmpeg::format::Pixel::UYVY422,
                    _ => ffmpeg::format::Pixel::NV12,
                };

                // The zero-copy VideoToolbox path never materializes CPU
                // frames, so the pool (a full frame allocation) is software
                // fallback only.
                let mut frame_pool = (!hw_input)
                    .then(|| FramePool::new(pixel_format, video_config.width, video_config.height));

                if ready_tx.send(Ok(())).is_err() {
                    return Err(anyhow!("Failed to send ready signal - receiver dropped"));
                }

                let mut slow_convert_count = 0u32;
                let mut slow_encode_count = 0u32;
                let mut total_frames = 0u64;
                let mut encode_failures = 0u64;
                let mut disk_monitor = DiskSpaceMonitor::new();
                let mut disk_exhausted = false;
                let slow_threshold_ms = frame_timing_log_threshold_ms(&video_config);
                let mut fallback_armed_by = None;

                while let Ok(Some((sample_buf, timestamp))) = video_rx.recv() {
                    if let Some(link) = &fallback_link {
                        link.backlog.record_taken();
                    }
                    let repeat = frame_accounting
                        .as_deref()
                        .is_some_and(ScreenFrameAccounting::next_is_repeat);
                    if matches!(
                        disk_monitor.poll(&base_path, &health_tx),
                        super::core::DiskSpacePollResult::Exhausted { .. }
                            | super::core::DiskSpacePollResult::Stopped
                    ) {
                        disk_exhausted = true;
                    }
                    if disk_exhausted {
                        if let Some(accounting) = &frame_accounting {
                            accounting.record_encoded(repeat, false, None);
                        }
                        continue;
                    }

                    if let Some(frame_pool) = frame_pool.as_mut() {
                        let convert_start = std::time::Instant::now();
                        let frame = frame_pool.get_frame();
                        let fill_result = fill_frame_from_sample_buf(&sample_buf, frame);
                        let convert_elapsed_ms = convert_start.elapsed().as_millis();

                        if convert_elapsed_ms > slow_threshold_ms {
                            slow_convert_count += 1;
                            if slow_convert_count <= 5 || slow_convert_count.is_multiple_of(100) {
                                debug!(
                                    elapsed_ms = convert_elapsed_ms,
                                    count = slow_convert_count,
                                    "fill_frame_from_sample_buf exceeded {}ms threshold",
                                    slow_threshold_ms
                                );
                            }
                        }

                        match fill_result {
                            Ok(()) => {
                                let encode_start = std::time::Instant::now();
                                let owned_frame = frame_pool.take_frame();

                                match encoder_clone.lock() {
                                    Ok(mut encoder) => {
                                        let result = encoder
                                            .queue_frame(owned_frame, timestamp)
                                            .map_err(anyhow::Error::from);
                                        record_encode(
                                            &mut instant_origin,
                                            timestamp,
                                            frame_accounting.as_deref(),
                                            repeat,
                                            result.is_ok(),
                                            &encoder,
                                        );
                                        handle_encode_result(
                                            &mut encoder,
                                            result,
                                            &mut encode_failures,
                                            &health_tx,
                                            "screen",
                                        )?;
                                    }
                                    Err(_) => {
                                        error!("Encoder mutex poisoned - encoder thread likely panicked, stopping");
                                        return Err(anyhow!("Encoder mutex poisoned - all subsequent frames would be lost"));
                                    }
                                }

                                let encode_elapsed_ms = encode_start.elapsed().as_millis();

                                if encode_elapsed_ms > slow_threshold_ms {
                                    slow_encode_count += 1;
                                    if slow_encode_count <= 5
                                        || slow_encode_count.is_multiple_of(100)
                                    {
                                        debug!(
                                            elapsed_ms = encode_elapsed_ms,
                                            count = slow_encode_count,
                                            "encoder.queue_frame exceeded {}ms threshold",
                                            slow_threshold_ms
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                if let Some(accounting) = &frame_accounting {
                                    accounting.record_encoded(repeat, false, None);
                                }
                                warn!("Failed to convert frame: {e:?}");
                            }
                        }
                    } else {
                        let encode_start = std::time::Instant::now();

                        match encoder_clone.lock() {
                            Ok(mut encoder) => {
                                if let Some(link) = &fallback_link {
                                    arm_encoder_fallback(
                                        link,
                                        &mut encoder,
                                        &mut fallback_armed_by,
                                    );
                                }
                                let result = match sample_buf.image_buf() {
                                    Some(image_buf) => {
                                        let ptr = (std::ptr::from_ref(image_buf)
                                            as *const std::ffi::c_void)
                                            .cast_mut();
                                        unsafe { encoder.queue_hw_pixel_buffer(ptr, timestamp) }
                                            .map_err(anyhow::Error::from)
                                    }
                                    None => Err(anyhow!("sample buffer has no image buffer")),
                                };
                                record_encode(
                                    &mut instant_origin,
                                    timestamp,
                                    frame_accounting.as_deref(),
                                    repeat,
                                    result.is_ok(),
                                    &encoder,
                                );
                                handle_encode_result(
                                    &mut encoder,
                                    result,
                                    &mut encode_failures,
                                    &health_tx,
                                    "screen",
                                )?;
                                if let Some(link) = &fallback_link {
                                    report_encoder_fallback(
                                        link,
                                        &mut encoder,
                                        fallback_armed_by.as_ref(),
                                        frame_accounting.as_deref(),
                                        &health_tx,
                                    );
                                }
                            }
                            Err(_) => {
                                error!("Encoder mutex poisoned - encoder thread likely panicked, stopping");
                                return Err(anyhow!("Encoder mutex poisoned - all subsequent frames would be lost"));
                            }
                        }

                        let encode_elapsed_ms = encode_start.elapsed().as_millis();

                        if encode_elapsed_ms > slow_threshold_ms {
                            slow_encode_count += 1;
                            if slow_encode_count <= 5 || slow_encode_count.is_multiple_of(100) {
                                debug!(
                                    elapsed_ms = encode_elapsed_ms,
                                    count = slow_encode_count,
                                    "encoder.queue_hw_pixel_buffer exceeded {}ms threshold",
                                    slow_threshold_ms
                                );
                            }
                        }
                    }

                    total_frames += 1;
                }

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
                        "M4S encoder timing summary (using SegmentedVideoEncoder)"
                    );
                }

                Ok(())
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("M4S encoder thread ended unexpectedly"))??;

        self.state = Some(EncoderState {
            instant_content,
            video_tx,
            encoder,
            encoder_handle: Some(encoder_handle),
        });

        self.started = true;

        info!(
            path = %self.base_path.display(),
            encoder = %codec_name,
            video_encoder = ?self.video_encoder,
            hw_input,
            "Started M4S fragmented video encoder"
        );

        Ok(())
    }
}

impl VideoMuxer for MacOSFragmentedM4SMuxer {
    type VideoFrame = screen_capture::VideoFrame;

    fn can_retry_video_frame(&self, timestamp: Duration) -> bool {
        self.retry_timestamp == Some(timestamp)
    }

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        self.retry_timestamp = None;
        let Some(adjusted_timestamp) = self.pause.adjust(timestamp)? else {
            return Ok(());
        };

        if !self.started {
            self.start_encoder()?;
        }

        let accounting = self.frame_accounting.as_deref();
        let repeat = frame.capture.is_none();
        if let (Some(accounting), Some(carry)) =
            (accounting, frame.capture.map(|receipt| receipt.loss))
        {
            accounting.record_accepted(carry, !self.accounted_first_frame);
            if let Some(watch) = &mut self.encoder_fallback
                && self.accounted_first_frame
            {
                watch
                    .trigger
                    .capture_gap(carry.capture_skipped, watch.link.backlog.held());
            }
            self.accounted_first_frame = true;
        }

        if let Some(state) = &self.state {
            if let Some(accounting) = accounting {
                accounting.before_handing_to_encoder(repeat);
            }
            match state
                .video_tx
                .try_send(Some((frame.sample_buf, adjusted_timestamp)))
            {
                Ok(()) => {
                    self.last_admitted_timestamp =
                        self.last_admitted_timestamp.max(Some(adjusted_timestamp));
                    self.frame_drops.record_frame();
                    if let Some(accounting) = accounting {
                        accounting.record_handed_to_encoder(repeat);
                    }
                    if let Some(watch) = &self.encoder_fallback {
                        watch.link.backlog.record_handed();
                    }
                }
                Err(e) => match e {
                    std::sync::mpsc::TrySendError::Full(_) => {
                        if self
                            .last_admitted_timestamp
                            .is_none_or(|last| adjusted_timestamp > last)
                        {
                            self.retry_timestamp = Some(timestamp);
                        }
                        self.frame_drops.record_drop();
                        if let Some(accounting) = accounting {
                            accounting.record_muxer_dropped(repeat);
                        }
                    }
                    std::sync::mpsc::TrySendError::Disconnected(_) => {
                        return Err(anyhow!("M4S encoder channel disconnected"));
                    }
                },
            }
        }

        if let Some(accounting) = accounting {
            report_frame_loss(accounting, &mut self.loss_window, &self.health_tx);
            if let Some(watch) = &mut self.encoder_fallback
                && let Some(window) = watch
                    .trigger
                    .observe(std::time::Instant::now(), accounting.totals())
            {
                *watch
                    .link
                    .request
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(window);
            }
        }

        Ok(())
    }
}

impl AudioMuxer for MacOSFragmentedM4SMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> anyhow::Result<()> {
        Ok(())
    }
}

pub struct MacOSFragmentedM4SCameraMuxer {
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
    segment_tx: Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>,
    health_tx: SharedHealthSender,
}

pub struct MacOSFragmentedM4SCameraMuxerConfig {
    pub segment_duration: Duration,
    pub preset: H264Preset,
    pub bpp: f32,
    pub output_size: Option<(u32, u32)>,
    pub shared_pause_state: Option<SharedPauseState>,
    pub disk_space_callback: Option<DiskSpaceCallback>,
    pub segment_tx: Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>,
}

impl Default for MacOSFragmentedM4SCameraMuxerConfig {
    fn default() -> Self {
        Self {
            segment_duration: Duration::from_secs(2),
            preset: H264Preset::Ultrafast,
            bpp: H264EncoderBuilder::QUALITY_BPP,
            output_size: None,
            shared_pause_state: None,
            disk_space_callback: None,
            segment_tx: None,
        }
    }
}

impl Muxer for MacOSFragmentedM4SCameraMuxer {
    type Config = MacOSFragmentedM4SCameraMuxerConfig;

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

        Ok(Self {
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
                "muxer:macos-fragmented-camera",
            ),
            started: false,
            disk_space_callback: config.disk_space_callback,
            segment_tx: config.segment_tx,
            health_tx: SharedHealthSender::new(),
        })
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
                        trace!("M4S camera encoder channel closed during stop retry");
                        return;
                    }
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                }
            }
            warn!(
                "M4S camera encoder channel still full after retries, finish() will deliver sentinel"
            );
        }
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        if let Some(state) = self.state.take()
            && let Err(error) = finish_segmented_encoder(
                state,
                timestamp,
                "M4S camera encoder",
                "Failed to finish camera segmented encoder",
                &self.health_tx,
                None,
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

impl MacOSFragmentedM4SCameraMuxer {
    fn start_encoder(&mut self) -> anyhow::Result<()> {
        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "M4S camera muxer encoder channel buffer size"
        );

        let (video_tx, video_rx) =
            sync_channel::<Option<(cidre::arc::R<cidre::cm::SampleBuf>, Duration)>>(buffer_size);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let encoder_config = SegmentedVideoEncoderConfig {
            segment_duration: self.segment_duration,
            preset: self.preset,
            bpp: self.bpp,
            output_size: self.output_size,
            prefer_videotoolbox_hw_input: true,
            ..Default::default()
        };

        let mut encoder = SegmentedVideoEncoder::init_write_behind(
            self.base_path.clone(),
            self.video_config,
            encoder_config,
            true,
        )?;
        if let Some(callback) = &self.disk_space_callback {
            encoder.set_disk_space_callback(callback.clone());
        }
        if let Some(tx) = &self.segment_tx {
            encoder.set_segment_callback(tx.clone());
        }
        let hw_input = encoder.is_videotoolbox_hw_input();
        let encoder = Arc::new(Mutex::new(encoder));
        let encoder_clone = encoder.clone();
        let video_config = self.video_config;
        let health_tx = self.health_tx.clone();
        let base_path = self.base_path.clone();

        let encoder_handle = std::thread::Builder::new()
            .name("m4s-camera-segment-encoder".to_string())
            .spawn(move || {
                let pixel_format = match video_config.pixel_format {
                    cap_media_info::Pixel::NV12 => ffmpeg::format::Pixel::NV12,
                    cap_media_info::Pixel::BGRA => ffmpeg::format::Pixel::BGRA,
                    cap_media_info::Pixel::UYVY422 => ffmpeg::format::Pixel::UYVY422,
                    _ => ffmpeg::format::Pixel::NV12,
                };

                let mut frame_pool = (!hw_input)
                    .then(|| FramePool::new(pixel_format, video_config.width, video_config.height));
                let mut hw_scaler: Option<crate::sources::FrameScaler> = None;

                if ready_tx.send(Ok(())).is_err() {
                    return Err(anyhow!(
                        "Failed to send ready signal - camera receiver dropped"
                    ));
                }

                let mut slow_convert_count = 0u32;
                let mut slow_encode_count = 0u32;
                let mut total_frames = 0u64;
                let mut encode_failures = 0u64;
                let mut disk_monitor = DiskSpaceMonitor::new();
                let mut disk_exhausted = false;
                let slow_threshold_ms = frame_timing_log_threshold_ms(&video_config);

                while let Ok(Some((sample_buf, timestamp))) = video_rx.recv() {
                    if matches!(
                        disk_monitor.poll(&base_path, &health_tx),
                        super::core::DiskSpacePollResult::Exhausted { .. }
                            | super::core::DiskSpacePollResult::Stopped
                    ) {
                        disk_exhausted = true;
                    }
                    if disk_exhausted {
                        continue;
                    }

                    let convert_start = std::time::Instant::now();
                    let prepared = match frame_pool.as_mut() {
                        Some(frame_pool) => {
                            fill_frame_from_sample_buf(&sample_buf, frame_pool.get_frame())
                                .map(|()| None)
                                .map_err(|e| anyhow!("{e:?}"))
                        }
                        None => prepare_camera_hw_input(sample_buf, &video_config, &mut hw_scaler)
                            .map(Some),
                    };
                    let convert_elapsed_ms = convert_start.elapsed().as_millis();

                    if convert_elapsed_ms > slow_threshold_ms {
                        slow_convert_count += 1;
                        if slow_convert_count <= 5 || slow_convert_count.is_multiple_of(100) {
                            debug!(
                                elapsed_ms = convert_elapsed_ms,
                                count = slow_convert_count,
                                "Camera fill_frame_from_sample_buf exceeded {}ms threshold",
                                slow_threshold_ms
                            );
                        }
                    }

                    match prepared {
                        Ok(hw_sample_buf) => {
                            let encode_start = std::time::Instant::now();

                            match encoder_clone.lock() {
                                Ok(mut encoder) => {
                                    let result = match (frame_pool.as_mut(), hw_sample_buf.as_ref())
                                    {
                                        (Some(frame_pool), _) => encoder
                                            .queue_frame(frame_pool.take_frame(), timestamp)
                                            .map_err(anyhow::Error::from),
                                        (None, Some(ready_buf)) => match ready_buf.image_buf() {
                                            Some(image_buf) => {
                                                let ptr = (std::ptr::from_ref(image_buf)
                                                    as *const std::ffi::c_void)
                                                    .cast_mut();
                                                unsafe {
                                                    encoder.queue_hw_pixel_buffer(ptr, timestamp)
                                                }
                                                .map_err(anyhow::Error::from)
                                            }
                                            None => Err(anyhow!("sample buffer has no image buffer")),
                                        },
                                        (None, None) => {
                                            Err(anyhow!("sample buffer has no image buffer"))
                                        }
                                    };
                                    handle_encode_result(
                                        &mut encoder,
                                        result,
                                        &mut encode_failures,
                                        &health_tx,
                                        "camera",
                                    )?;
                                }
                                Err(_) => {
                                    error!("Camera encoder mutex poisoned - encoder thread likely panicked, stopping");
                                    return Err(anyhow!("Camera encoder mutex poisoned - all subsequent frames would be lost"));
                                }
                            }

                            let encode_elapsed_ms = encode_start.elapsed().as_millis();

                            if encode_elapsed_ms > slow_threshold_ms {
                                slow_encode_count += 1;
                                if slow_encode_count <= 5 || slow_encode_count.is_multiple_of(100) {
                                    debug!(
                                        elapsed_ms = encode_elapsed_ms,
                                        count = slow_encode_count,
                                        "Camera encoder.queue_frame exceeded {}ms threshold",
                                        slow_threshold_ms
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            warn!("Failed to convert camera frame: {e:?}");
                        }
                    }

                    total_frames += 1;
                }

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
                        "M4S camera encoder timing summary"
                    );
                }

                Ok(())
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("M4S camera encoder thread ended unexpectedly"))??;

        self.state = Some(EncoderState {
            instant_content: None,
            video_tx,
            encoder,
            encoder_handle: Some(encoder_handle),
        });

        self.started = true;

        info!(
            path = %self.base_path.display(),
            hw_input,
            "Started M4S fragmented camera encoder"
        );

        Ok(())
    }
}

// Mid-recording camera switches (`CameraTrackInput::attach`) can change frame size or pixel
// format on the same track, so mismatched frames are hardware-converted to match the encoder
// instead of being dropped.
fn prepare_camera_hw_input(
    sample_buf: cidre::arc::R<cidre::cm::SampleBuf>,
    video_config: &VideoInfo,
    hw_scaler: &mut Option<crate::sources::FrameScaler>,
) -> anyhow::Result<cidre::arc::R<cidre::cm::SampleBuf>> {
    let image_buf = sample_buf
        .image_buf()
        .ok_or_else(|| anyhow!("sample buffer has no image buffer"))?;
    if image_buf.pixel_format() == cidre::cv::PixelFormat::_420V
        && image_buf.width() == video_config.width as usize
        && image_buf.height() == video_config.height as usize
    {
        return Ok(sample_buf);
    }
    let scaler = match hw_scaler {
        Some(scaler) => scaler,
        None => {
            let created = crate::sources::FrameScaler::copier(
                video_config.width as usize,
                video_config.height as usize,
            )
            .ok_or_else(|| {
                anyhow!(
                    "failed to initialize camera hardware scaler for {}x{}",
                    video_config.width,
                    video_config.height
                )
            })?;
            hw_scaler.insert(created)
        }
    };
    scaler
        .scale_frame(&sample_buf)
        .ok_or_else(|| anyhow!("failed to scale/convert camera frame for zero-copy encoder"))
}

impl VideoMuxer for MacOSFragmentedM4SCameraMuxer {
    type VideoFrame = NativeCameraFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        let Some(adjusted_timestamp) = self.pause.adjust(timestamp)? else {
            return Ok(());
        };

        if !self.started {
            self.start_encoder()?;
        }

        if let Some(state) = &self.state {
            match state
                .video_tx
                .try_send(Some((frame.sample_buf, adjusted_timestamp)))
            {
                Ok(()) => {
                    self.frame_drops.record_frame();
                }
                Err(e) => match e {
                    std::sync::mpsc::TrySendError::Full(_) => {
                        self.frame_drops.record_drop();
                    }
                    std::sync::mpsc::TrySendError::Disconnected(_) => {
                        return Err(anyhow!("M4S camera encoder channel disconnected"));
                    }
                },
            }
        }

        Ok(())
    }
}

impl AudioMuxer for MacOSFragmentedM4SCameraMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod instant_writer_tests {
    use super::*;

    #[tokio::test]
    async fn instant_writer_pin_precedes_the_first_frame() {
        for timed in [false, true] {
            let project = tempfile::tempdir().unwrap();
            let content = project.path().join("content");
            let mut tasks = TaskPool::default();
            let mut muxer = MacOSFragmentedM4SMuxer::setup(
                MacOSFragmentedM4SMuxerConfig {
                    timed_fragments: timed,
                    ..Default::default()
                },
                content.join("display"),
                Some(VideoInfo::from_raw(
                    cap_media_info::RawVideoFormat::Bgra,
                    16,
                    16,
                    30,
                )),
                None,
                Arc::new(AtomicBool::new(false)),
                &mut tasks,
            )
            .await
            .unwrap();
            assert_eq!(
                crate::instant_video::ensure_finished(&content).is_ok(),
                timed
            );
            assert!(!muxer.started);
            muxer.finish(Duration::ZERO).unwrap().unwrap();
            assert!(crate::instant_video::ensure_finished(&content).is_ok());
            assert!(!crate::instant_video::is_incomplete(project.path()).unwrap());
        }
    }

    #[test]
    fn encoder_exit_error_blocks_upload_before_the_worker_is_dropped() {
        for (result, failed, timed_out) in [
            (
                BlockingThreadFinish::TimedOut(anyhow!("encoder did not join")),
                true,
                true,
            ),
            (
                BlockingThreadFinish::Failed(anyhow!("encoder failed")),
                true,
                false,
            ),
            (BlockingThreadFinish::Clean, false, false),
        ] {
            let project = tempfile::tempdir().unwrap();
            let content = project.path().join("content");
            std::fs::create_dir(&content).unwrap();
            let joined = encoder_join_result(result, Some(&content));
            assert_eq!(joined.is_err(), timed_out);
            assert_eq!(joined.ok().flatten().is_some(), failed && !timed_out);
            assert_eq!(
                crate::instant_video::is_incomplete(project.path()).unwrap(),
                failed
            );
        }
        assert!(
            encoder_join_result(BlockingThreadFinish::TimedOut(anyhow!("studio")), None).is_err()
        );
    }
}

#[cfg(test)]
mod camera_hw_input_tests {
    use super::*;
    use cidre::{arc, cf, cm, cv};

    const WIDTH: usize = 320;
    const HEIGHT: usize = 240;
    const FRAMES: usize = 20;

    fn sample_buf_sized(
        width: usize,
        height: usize,
        format: cv::PixelFormat,
        index: usize,
    ) -> arc::R<cm::SampleBuf> {
        let io_surface_properties = cf::Dictionary::new();
        let keys: [&cf::Type; 1] = [cv::pixel_buffer::keys::io_surf_props().as_ref()];
        let values: [&cf::Type; 1] = [io_surface_properties.as_ref()];
        let attrs = cf::Dictionary::with_keys_values(&keys, &values).unwrap();
        let mut pixel_buf = cv::PixelBuf::new(width, height, format, Some(&attrs)).unwrap();
        assert!(pixel_buf.io_surf().is_some());
        unsafe {
            pixel_buf
                .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                .result()
                .unwrap();
            for plane in 0..pixel_buf.plane_count().max(1) {
                let (base, stride, rows) = if pixel_buf.plane_count() == 0 {
                    let (base, stride) =
                        super::super::macos_frame_convert::test_base_address(pixel_buf.as_ref());
                    (base, stride, height)
                } else {
                    (
                        pixel_buf.plane_base_address(plane).cast_mut(),
                        pixel_buf.plane_bytes_per_row(plane),
                        pixel_buf.plane_height(plane),
                    )
                };
                for row in 0..rows {
                    for col in 0..stride {
                        let value = if plane == 0 {
                            40 + ((row + col + index * 3) % 160)
                        } else {
                            128
                        };
                        *base.add(row * stride + col) = value as u8;
                    }
                }
            }
            pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
        }
        let format_desc = cm::VideoFormatDesc::with_image_buf(pixel_buf.as_ref()).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::new(index as i64, 30),
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(
            pixel_buf.as_ref(),
            true,
            None,
            std::ptr::null(),
            format_desc.as_ref(),
            &timing,
        )
        .unwrap()
    }

    fn sample_buf(format: cv::PixelFormat, index: usize) -> arc::R<cm::SampleBuf> {
        sample_buf_sized(WIDTH, HEIGHT, format, index)
    }

    fn decoded_luma(dir: &std::path::Path) -> Vec<Vec<u8>> {
        let mut segments: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segments.sort();
        let output = dir.join("assembled.mp4");
        cap_enc_ffmpeg::remux::concatenate_m4s_segments_with_init(
            &dir.join("init.mp4"),
            &segments,
            &output,
        )
        .unwrap();

        let mut input = ffmpeg::format::input(&output).unwrap();
        let stream_index = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .unwrap()
            .index();
        let params = input.stream(stream_index).unwrap().parameters();
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(params)
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        let mut frames = Vec::new();
        let mut collect = |decoder: &mut ffmpeg::decoder::Video| {
            let mut frame = ffmpeg::frame::Video::empty();
            while decoder.receive_frame(&mut frame).is_ok() {
                assert_eq!(
                    (frame.width() as usize, frame.height() as usize),
                    (WIDTH, HEIGHT)
                );
                let stride = frame.stride(0);
                frames.push(
                    (0..HEIGHT)
                        .flat_map(|row| frame.data(0)[row * stride..row * stride + WIDTH].to_vec())
                        .collect(),
                );
            }
        };
        for (stream, packet) in input.packets() {
            if stream.index() == stream_index && decoder.send_packet(&packet).is_ok() {
                collect(&mut decoder);
            }
        }
        let _ = decoder.send_eof();
        collect(&mut decoder);
        frames
    }

    async fn record(
        format: cv::PixelFormat,
        raw: cap_media_info::RawVideoFormat,
        output_size: Option<(u32, u32)>,
    ) -> (bool, Vec<Vec<u8>>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = TaskPool::default();
        let mut muxer = MacOSFragmentedM4SCameraMuxer::setup(
            MacOSFragmentedM4SCameraMuxerConfig {
                output_size,
                ..Default::default()
            },
            dir.path().join("camera"),
            Some(VideoInfo::from_raw(raw, WIDTH as u32, HEIGHT as u32, 30)),
            None,
            Arc::new(AtomicBool::new(false)),
            &mut tasks,
        )
        .await
        .unwrap();

        let start = std::time::Instant::now();
        for index in 0..FRAMES {
            let timestamp = Duration::from_millis(index as u64 * 33);
            muxer
                .send_video_frame(
                    NativeCameraFrame {
                        sample_buf: sample_buf(format, index),
                        timestamp: cap_timestamp::Timestamp::Instant(start + timestamp),
                    },
                    timestamp,
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let hw_input = muxer
            .state
            .as_ref()
            .unwrap()
            .encoder
            .lock()
            .unwrap()
            .is_videotoolbox_hw_input();
        muxer
            .finish(Duration::from_millis(FRAMES as u64 * 33))
            .unwrap()
            .unwrap();
        let frames = if output_size.is_none() {
            decoded_luma(&dir.path().join("camera"))
        } else {
            Vec::new()
        };
        (hw_input, frames, dir)
    }

    fn mean_abs_delta(a: &[u8], b: &[u8]) -> f64 {
        a.iter()
            .zip(b)
            .map(|(a, b)| a.abs_diff(*b) as f64)
            .sum::<f64>()
            / a.len() as f64
    }

    #[tokio::test]
    async fn nv12_iosurface_camera_frames_encode_zero_copy() {
        let (hw_input, frames, _dir) = record(
            cv::PixelFormat::_420V,
            cap_media_info::RawVideoFormat::Nv12,
            None,
        )
        .await;
        if !hw_input {
            assert!(
                std::env::var_os("CAP_REQUIRE_VIDEOTOOLBOX").is_none(),
                "zero-copy VideoToolbox input is required but unavailable"
            );
            eprintln!("skipped: zero-copy VideoToolbox input unavailable");
            return;
        }
        assert!(
            frames.len() >= FRAMES - 1,
            "decoded {} frames",
            frames.len()
        );
        for (index, decoded) in frames.iter().enumerate() {
            let source = sample_buf(cv::PixelFormat::_420V, index);
            let mut expected =
                ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, WIDTH as u32, HEIGHT as u32);
            super::fill_frame_from_sample_buf(&source, &mut expected).unwrap();
            let stride = expected.stride(0);
            let expected: Vec<u8> = (0..HEIGHT)
                .flat_map(|row| expected.data(0)[row * stride..row * stride + WIDTH].to_vec())
                .collect();
            let delta = mean_abs_delta(decoded, &expected);
            assert!(delta < 6.0, "frame {index} mean luma delta {delta}");
        }
    }

    #[tokio::test]
    async fn non_nv12_and_scaled_camera_output_keep_the_software_frame_path() {
        let (hw_input, frames, _dir) = record(
            cv::PixelFormat::_2VUY,
            cap_media_info::RawVideoFormat::Uyvy,
            None,
        )
        .await;
        assert!(!hw_input);
        assert!(
            frames.len() >= FRAMES - 1,
            "decoded {} frames",
            frames.len()
        );

        let (hw_input, _, dir) = record(
            cv::PixelFormat::_420V,
            cap_media_info::RawVideoFormat::Nv12,
            Some((160, 120)),
        )
        .await;
        assert!(!hw_input);
        assert!(
            std::fs::read_dir(dir.path().join("camera"))
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "m4s"))
        );
    }

    #[test]
    fn hw_input_passes_matching_frames_and_converts_camera_switches() {
        let config = VideoInfo::from_raw(
            cap_media_info::RawVideoFormat::Nv12,
            WIDTH as u32,
            HEIGHT as u32,
            30,
        );
        let mut scaler = None;
        let matching = sample_buf(cv::PixelFormat::_420V, 0);
        let original_ptr = std::ptr::from_ref(matching.image_buf().unwrap());
        let passthrough = prepare_camera_hw_input(matching, &config, &mut scaler).unwrap();
        assert!(scaler.is_none());
        assert_eq!(
            std::ptr::from_ref(passthrough.image_buf().unwrap()),
            original_ptr
        );

        let resized = prepare_camera_hw_input(
            sample_buf_sized(640, 480, cv::PixelFormat::_420V, 1),
            &config,
            &mut scaler,
        )
        .unwrap();
        assert!(scaler.is_some());
        let resized_img = resized.image_buf().unwrap();
        assert_eq!(resized_img.pixel_format(), cv::PixelFormat::_420V);
        assert_eq!((resized_img.width(), resized_img.height()), (WIDTH, HEIGHT));

        let converted = prepare_camera_hw_input(
            sample_buf_sized(640, 480, cv::PixelFormat::_2VUY, 2),
            &config,
            &mut scaler,
        )
        .unwrap();
        let converted_img = converted.image_buf().unwrap();
        assert_eq!(converted_img.pixel_format(), cv::PixelFormat::_420V);
        assert_eq!(
            (converted_img.width(), converted_img.height()),
            (WIDTH, HEIGHT)
        );
    }

    #[tokio::test]
    async fn mid_recording_camera_switch_keeps_encoding_frames() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = TaskPool::default();
        let mut muxer = MacOSFragmentedM4SCameraMuxer::setup(
            MacOSFragmentedM4SCameraMuxerConfig::default(),
            dir.path().join("camera"),
            Some(VideoInfo::from_raw(
                cap_media_info::RawVideoFormat::Nv12,
                WIDTH as u32,
                HEIGHT as u32,
                30,
            )),
            None,
            Arc::new(AtomicBool::new(false)),
            &mut tasks,
        )
        .await
        .unwrap();

        let start = std::time::Instant::now();
        for index in 0..FRAMES {
            let timestamp = Duration::from_millis(index as u64 * 33);
            let buf = if index < FRAMES / 2 {
                sample_buf_sized(WIDTH, HEIGHT, cv::PixelFormat::_420V, index)
            } else {
                sample_buf_sized(640, 480, cv::PixelFormat::_420V, index)
            };
            muxer
                .send_video_frame(
                    NativeCameraFrame {
                        sample_buf: buf,
                        timestamp: cap_timestamp::Timestamp::Instant(start + timestamp),
                    },
                    timestamp,
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        muxer
            .finish(Duration::from_millis(FRAMES as u64 * 33))
            .unwrap()
            .unwrap();
        let frames = decoded_luma(&dir.path().join("camera"));
        assert!(
            frames.len() >= FRAMES - 1,
            "decoded {} of {FRAMES} frames across mid-recording camera switch",
            frames.len()
        );
    }
}
