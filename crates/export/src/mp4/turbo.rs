//! Turbo export: the timeline is split into GOP-aligned chunks that render
//! and encode concurrently on a persistent worker pool. Each chunk starts
//! its own libx264 encoder, while render workers keep their decoders,
//! runtime and renderer warm across the chunks they pick up, and chunk
//! packets stream straight into the interleaving stitcher instead of
//! spooling through temporary files.
//!
//! libx264 runs in constant quality capped at the export's bitrate. On Apple
//! silicon the single hardware encoder is the standard export's ceiling,
//! while libx264 across all cores is faster at matching quality.

use super::*;
use cap_editor::InputSounds;
use cap_enc_ffmpeg::h264::SoftwareEncoderTuning;
use cap_project::{ProjectConfiguration, RecordingMeta, StudioRecordingMeta};
use cap_rendering::{ProjectRecordingsMeta, RenderVideoConstants};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

mod plan;
mod stitch;
mod worker;

use stitch::StitchInput;
use worker::{ChunkWork, WorkQueue};

/// Chunks in flight can each queue this many encoded packets for the
/// stitcher before backpressure pauses their encoder.
const PACKET_QUEUE: usize = 64;

/// Frames a later chunk renders and discards before its first frame, so
/// state carried from frame to frame (the camera blur's mask smoothing)
/// matches a standard export's at the seam.
pub(crate) fn preroll_frames(fps: u32, start: u32) -> u32 {
    (fps / 2).max(16).min(start)
}

pub(crate) fn moov_reserve_bytes(total_frames: u32, fps: u32) -> u64 {
    plan::moov_reserve_bytes(total_frames, fps)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn overloaded_for_load(cores: usize, load: f64) -> bool {
    let cores = cores.max(1) as f64;
    let threshold = (cores * 2.0).max(cores + 16.0);
    load.is_finite() && load > threshold
}

fn host_is_overloaded(cores: usize) -> bool {
    #[cfg(unix)]
    {
        let mut load = 0.0f64;
        let sampled = unsafe { libc::getloadavg(&mut load, 1) };
        sampled == 1 && overloaded_for_load(cores, load)
    }
    #[cfg(not(unix))]
    {
        let _ = cores;
        false
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TurboOptions {
    /// Overrides how many chunks run at once, however short they get.
    pub chunks: Option<usize>,
    /// Returns the turbo pipeline's error instead of exporting again with
    /// the standard pipeline.
    pub strict: bool,
}

/// Whether turbo has been measured faster than the hardware encoder here.
pub fn recommended() -> bool {
    recommended_for(
        std::thread::available_parallelism()
            .map(|cores| cores.get())
            .unwrap_or(1),
    )
}

pub fn recommended_for(cores: usize) -> bool {
    cfg!(target_os = "macos") && cores >= 8
}

pub(crate) enum TurboError {
    Cancelled,
    Failed(String),
}

impl From<String> for TurboError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

/// libx264 constant quality per bits per pixel and frame rate. Each preset's
/// value matched or beat the hardware encoder's SSIM and PSNR at that preset
/// against a lossless render of real recordings, at a smaller file, at 15, 30
/// and 60 fps. At 60 fps the hardware encoder spends its higher bitrate on
/// repeated source frames that libx264 makes nearly free, so matching it
/// takes 3 steps more quality; at 15 fps 2 steps less still beats it.
fn constant_quality(bpp: f32, fps: u32) -> u8 {
    const POINTS: [(f32, f32); 4] = [(0.04, 22.0), (0.08, 20.0), (0.15, 18.0), (0.3, 15.0)];
    let position = bpp.max(f32::MIN_POSITIVE).log2();
    let crf = POINTS
        .windows(2)
        .find_map(|pair| {
            let (low, high) = (pair[0], pair[1]);
            let (from, to) = (low.0.log2(), high.0.log2());
            (position <= to).then(|| {
                let t = ((position - from) / (to - from)).clamp(0.0, 1.0);
                low.1 + (high.1 - low.1) * t
            })
        })
        .unwrap_or(POINTS[POINTS.len() - 1].1);
    let fps = fps as f32;
    let offset = if fps >= 30.0 {
        -3.0 * ((fps - 30.0) / 30.0).min(1.0)
    } else {
        2.0 * ((30.0 - fps) / 15.0).min(1.0)
    };
    (crf + offset).round() as u8
}

pub(crate) struct Progress<F> {
    frames: Mutex<(u32, F)>,
    stop: Arc<AtomicBool>,
    user: Option<Arc<AtomicBool>>,
    cancelled: AtomicBool,
    failure: Mutex<Option<String>>,
}

impl<F: FnMut(u32) -> bool> Progress<F> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
            || self
                .user
                .as_ref()
                .is_some_and(|user| user.load(Ordering::Relaxed))
    }

    fn frame_rendered(&self) -> bool {
        if self.stopped() {
            return false;
        }
        let mut frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        let (rendered, on_progress) = &mut *frames;
        let keep_going = on_progress(*rendered);
        *rendered += 1;
        if !keep_going {
            self.cancelled.store(true, Ordering::Relaxed);
            self.stop.store(true, Ordering::Relaxed);
        }
        keep_going
    }

    /// Stops every part of the export, keeping the first failure: the parts
    /// it stops fail afterwards only because they were stopped.
    fn fail(&self, error: String) {
        let mut failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        if failure.is_none() && !self.stopped() {
            *failure = Some(error);
        }
        self.stop.store(true, Ordering::Relaxed);
    }

    fn was_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
            || self
                .user
                .as_ref()
                .is_some_and(|user| user.load(Ordering::Relaxed))
    }
}

#[derive(Clone)]
struct RenderShared {
    constants: Arc<RenderVideoConstants>,
    project: Arc<ProjectConfiguration>,
    recording_meta: Arc<RecordingMeta>,
    studio_meta: Arc<StudioRecordingMeta>,
    recordings: Arc<ProjectRecordingsMeta>,
    fps: u32,
    resolution_base: XY<u32>,
}

#[derive(Clone, Copy)]
struct EncoderSettings {
    video_info: VideoInfo,
    bpp: f32,
    optimize_filesize: bool,
    crf: u8,
    tuning: SoftwareEncoderTuning,
}

impl EncoderSettings {
    fn builder(&self) -> cap_enc_ffmpeg::h264::H264EncoderBuilder {
        let builder = H264Encoder::builder(self.video_info)
            .with_bpp(self.bpp)
            .with_export_settings()
            .with_external_conversion()
            .with_encoder_priority_override(&["libx264"])
            .with_software_tuning(self.tuning);
        if self.optimize_filesize {
            builder.with_crf(self.crf)
        } else {
            builder
        }
    }
}

const STOPPED: &str = "Export cancelled";

fn fill_input(
    input: &ExportFrame,
    frame: &mut ffmpeg::frame::Video,
    pts: i64,
) -> Result<(), String> {
    match &input.payload {
        ExportFramePayload::Cpu(nv12_data) => {
            fill_nv12_frame_direct(
                frame,
                nv12_data,
                input.width,
                input.height,
                input.y_stride,
                pts,
            );
            Ok(())
        }
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(surface) => {
            fill_nv12_frame_from_surface(frame, surface, input.width, input.height, pts)
                .ok_or_else(|| "failed to lock NV12 surface for encoding".to_string())
        }
    }
}

/// An export of the base's sample windows through the turbo encoder, for
/// size and time estimates.
pub(crate) async fn export_sampled(
    settings: Mp4ExportSettings,
    mut base: ExporterBase,
    on_progress: impl FnMut(u32) -> bool + Send + 'static,
) -> Result<PathBuf, String> {
    match export(
        settings,
        &mut base,
        TurboOptions {
            chunks: Some(1),
            strict: true,
        },
        Arc::new(Mutex::new(on_progress)),
    )
    .await
    {
        Ok(path) => Ok(path),
        Err(TurboError::Cancelled) => Err(STOPPED.to_string()),
        Err(TurboError::Failed(error)) => Err(error),
    }
}

struct LayersReuseGuard {
    previous: Option<String>,
}

impl LayersReuseGuard {
    fn install(key: String) -> Self {
        let previous = cap_rendering::layers_reuse_key();
        cap_rendering::set_layers_reuse_key(Some(key));
        Self { previous }
    }
}

impl Drop for LayersReuseGuard {
    fn drop(&mut self) {
        cap_rendering::set_layers_reuse_key(self.previous.take());
    }
}

pub(crate) async fn export<F: FnMut(u32) -> bool + Send + 'static>(
    settings: Mp4ExportSettings,
    base: &mut ExporterBase,
    options: TurboOptions,
    on_progress: Arc<Mutex<F>>,
) -> Result<PathBuf, TurboError> {
    let fps = settings.fps;
    let output_size = ProjectUniforms::get_output_size(
        &base.render_constants.options,
        &base.project_config,
        settings.resolution_base,
    );
    let total_frames = base.total_frames(fps);
    let cores = std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4);
    let sample_windows = base.sample_windows.clone();
    let stateful_preroll = plan::requires_stateful_preroll(&base.project_config);
    let output_pixels = u64::from(output_size.0) * u64::from(output_size.1);
    let plan_cores = if output_pixels >= 3840 * 2160 {
        cores.min(8)
    } else {
        cores
    };
    let host_busy = options.chunks.is_none() && host_is_overloaded(plan_cores);
    let plan = plan::plan(
        total_frames,
        fps,
        plan_cores,
        if sample_windows.is_some() || host_busy {
            Some(1)
        } else {
            options.chunks
        },
        stateful_preroll,
    );
    info!(
        chunks = plan.chunks.len(),
        workers = plan.workers,
        threads = plan.threads,
        stateful_preroll,
        host_busy,
        total_frames,
        "Exporting mp4 with turbo"
    );

    let mut video_info =
        VideoInfo::from_raw(RawVideoFormat::Nv12, output_size.0, output_size.1, fps);
    video_info.time_base = ffmpeg::Rational::new(1, fps as i32);
    let bpp = settings.effective_bpp();
    let encoder_settings = EncoderSettings {
        video_info,
        bpp,
        optimize_filesize: settings.optimize_filesize,
        crf: settings.compression.crf_value(),
        tuning: SoftwareEncoderTuning {
            threads: plan.threads,
            capped_crf: (!settings.optimize_filesize).then(|| constant_quality(bpp, fps)),
        },
    };

    let output_path = base.output_path.clone();
    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = base
        .streaming_audio
        .take()
        .map(|audio| audio.with_input_sounds(input_sounds.clone()));
    let audio_control = base.audio_cancellation.take();
    let temporary_output = base.staged_output.clone();
    let reserved_path = base.reserved_encoder_path.clone();
    let user_cancellation = base.user_cancellation.clone();
    let stop = audio_control
        .as_ref()
        .map(|control| control.stop.clone())
        .unwrap_or_default();
    let progress = Arc::new(Progress {
        frames: Mutex::new((0, move |frame| {
            (on_progress.lock().unwrap_or_else(PoisonError::into_inner))(frame)
        })),
        stop: stop.clone(),
        user: user_cancellation,
        cancelled: AtomicBool::new(false),
        failure: Mutex::new(None),
    });

    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let audio_validation = unused_audio.map(|validation| {
        let stop = stop.clone();
        tokio::task::spawn_blocking(move || {
            let result = validation.validate_to_end().map_err(Mp4PipelineError::from);
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            result
        })
    });

    let audio_segments = get_audio_segments(&base.segments).await;
    let music = load_music_tracks_uncached(&base.project_config, &base.project_path);
    let has_recording_audio = audio_segments
        .first()
        .filter(|_| !base.project_config.audio.mute)
        .is_some();
    let audio = (has_recording_audio || !music.is_empty() || input_sounds.is_some()).then(|| {
        let source = match streaming_audio.take() {
            Some(audio) => ExportAudioSource::Streaming(audio),
            None => ExportAudioSource::Renderer(
                AudioRenderer::new(audio_segments)
                    .with_music(music)
                    .with_input_sounds(input_sounds),
            ),
        };
        (source, base.project_config.clone())
    });

    static EXPORT_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let export_sequence = EXPORT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let _layers_reuse = LayersReuseGuard::install(format!(
        "{}@{}x{}@turbo-{export_sequence}",
        base.project_path.display(),
        output_size.0,
        output_size.1
    ));
    let shared = RenderShared {
        constants: base.render_constants.clone(),
        project: Arc::new(base.project_config.clone()),
        recording_meta: Arc::new(base.recording_meta.clone()),
        studio_meta: Arc::new(base.studio_meta.clone()),
        recordings: base.recordings.clone(),
        fps,
        resolution_base: settings.resolution_base,
    };
    let work = plan
        .chunks
        .iter()
        .enumerate()
        .map(|(index, range)| ChunkWork {
            range: range.clone(),
            preroll: if index == 0 || sample_windows.is_some() {
                0
            } else {
                plan::chunk_preroll(fps, range.start, stateful_preroll)
            },
        })
        .collect::<Vec<_>>();
    let (first_tx, first_chunk) = mpsc::sync_channel::<ExportFrame>(4);
    let mut feeds = Vec::with_capacity(work.len());
    feeds.push(None);
    let mut later_chunks = Vec::with_capacity(work.len().saturating_sub(1));
    for chunk in work.iter().skip(1) {
        let (tx, rx) = mpsc::sync_channel::<stitch::ChunkMessage>(PACKET_QUEUE);
        feeds.push(Some(tx));
        later_chunks.push((chunk.range.start, chunk.range.end, rx));
    }
    let screenshot_project_path =
        (sample_windows.is_none() && reserved_path.is_none()).then(|| base.project_path.clone());
    let queue = Arc::new(WorkQueue::new(
        work,
        encoder_settings,
        feeds,
        first_tx,
        screenshot_project_path,
        sample_windows.clone(),
        settings.force_ffmpeg_decoder,
        #[cfg(feature = "test-hooks")]
        base.turbo_chunk_failure,
    ));

    let mut renders = Vec::with_capacity(plan.workers.min(plan.chunks.len()));
    let spawn_failure = |error: std::io::Error| {
        stop.store(true, Ordering::Relaxed);
        TurboError::Failed(format!("Could not start a turbo export thread: {error}"))
    };
    for worker_id in 0..plan.workers.min(plan.chunks.len()) {
        let initial_segments = (worker_id == 0).then(|| worker::render_segments(&base.segments));
        renders.push(
            worker::spawn_worker(
                worker_id,
                shared.clone(),
                queue.clone(),
                progress.clone(),
                initial_segments,
            )
            .map_err(spawn_failure)?,
        );
    }

    let encoder_output_path = temporary_output
        .as_ref()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| output_path.clone());
    let reserve_frames = sample_windows
        .as_ref()
        .map_or(total_frames, cap_rendering::FrameWindows::len);
    let stitch_input = StitchInput {
        path: encoder_output_path,
        reserved_path: reserved_path.clone(),
        settings: encoder_settings,
        total_frames,
        reserve_frames,
        first_chunk,
        later_chunks,
        audio,
        streaming_audio,
        sample_timing: base.sample_timing.clone(),
    };
    let stitch_progress = progress.clone();
    let stitch_temporary_output = temporary_output.clone();
    let stitch_reserved_path = reserved_path;
    let result = tokio::task::spawn_blocking(move || {
        let _temporary_output_guard = stitch_temporary_output;
        let _reserved_path_guard = stitch_reserved_path;
        let stitched = stitch::stitch(stitch_input, &stitch_progress);
        if let Err(
            Mp4PipelineError::Failure(error)
            | Mp4PipelineError::AudioSourceFailure { message: error, .. },
        ) = &stitched
        {
            stitch_progress.fail(error.clone());
        }
        let mut errors = vec![stitched.err()];
        for render in renders {
            errors.push(match render.join() {
                Ok(Ok(())) => None,
                Ok(Err(error)) if error == STOPPED => Some(Mp4PipelineError::Interrupted),
                Ok(Err(error)) => Some(Mp4PipelineError::Failure(error)),
                Err(_) => Some(Mp4PipelineError::Failure(
                    "Turbo render thread panicked".to_string(),
                )),
            });
        }
        errors
    })
    .await
    .map_err(|error| TurboError::Failed(error.to_string()))?;
    let validation = match audio_validation {
        Some(task) => task
            .await
            .map_err(|error| Mp4PipelineError::Failure(error.to_string()))
            .and_then(|result| result)
            .err(),
        None => None,
    };

    let mut errors = result.into_iter().flatten().chain(validation);
    let error = errors.find(|error| !matches!(error, Mp4PipelineError::Interrupted));
    if progress.was_cancelled() {
        return Err(TurboError::Cancelled);
    }
    let first_failure = progress
        .failure
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(error) = first_failure {
        return Err(TurboError::Failed(error));
    }
    if let Some(error) = error {
        return Err(TurboError::Failed(error.message()));
    }
    if progress.stopped() {
        return Err(TurboError::Failed(
            "Turbo export stopped before it finished".to_string(),
        ));
    }
    drop(audio_control);
    Ok(output_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_cover_every_frame_in_order() {
        for (total, fps, cores, requested) in [
            (2312, 60, 10, None),
            (2312, 60, 10, Some(3)),
            (100, 30, 16, None),
            (7, 30, 16, Some(4)),
            (100_000, 60, 64, None),
        ] {
            let plan = plan::plan(total, fps, cores, requested, false);
            assert!(!plan.chunks.is_empty());
            assert_eq!(plan.chunks[0].start, 0);
            assert_eq!(plan.chunks.last().unwrap().end, total);
            for pair in plan.chunks.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
            assert!(plan.threads >= 1);
            assert!(plan.workers >= 1);
        }
    }

    #[test]
    fn preroll_covers_mask_smoothing_without_reaching_before_the_timeline() {
        assert_eq!(preroll_frames(60, 1000), 30);
        assert_eq!(preroll_frames(15, 1000), 16);
        assert_eq!(preroll_frames(30, 10), 10);
        assert_eq!(preroll_frames(30, 0), 0);
    }

    #[test]
    fn turbo_is_recommended_only_where_it_was_measured_faster() {
        assert_eq!(recommended_for(8), cfg!(target_os = "macos"));
        assert!(!recommended_for(4));
        assert!(!recommended_for(1));
    }

    #[test]
    fn overloaded_hosts_fall_back_to_one_wide_chunk() {
        assert!(!overloaded_for_load(10, 4.0));
        assert!(!overloaded_for_load(10, 26.0));
        assert!(overloaded_for_load(10, 26.5));
        assert!(overloaded_for_load(4, 20.5));
        assert!(!overloaded_for_load(4, 18.0));
        assert!(!overloaded_for_load(10, f64::NAN));
    }

    #[test]
    fn constant_quality_follows_the_presets() {
        for (compression, crf) in [
            (ExportCompression::Maximum, 15),
            (ExportCompression::Social, 18),
            (ExportCompression::Web, 20),
            (ExportCompression::Potato, 22),
        ] {
            assert_eq!(constant_quality(compression.bits_per_pixel(), 30), crf);
            assert_eq!(constant_quality(compression.bits_per_pixel(), 60), crf - 3);
            assert_eq!(constant_quality(compression.bits_per_pixel(), 15), crf + 2);
        }
        assert_eq!(constant_quality(1.0, 30), 15);
        assert_eq!(constant_quality(0.01, 30), 22);
        assert_eq!(constant_quality(0.0, 30), 22);
        assert_eq!(constant_quality(0.3, 120), 12);
        assert!((15..=22).contains(&constant_quality(0.2, 30)));
    }

    #[test]
    fn parameter_sets_compare_sps_and_pps_only() {
        let unit = |nal: &[u8]| [&[0u8, 0, 0, 1][..], nal].concat();
        let sps = [0x67, 0x64, 0x00, 0x28];
        let pps = [0x68, 0xee, 0x3c, 0x80];
        let sei = [0x06, 0x05, 0x01];
        let first = [unit(&sps), unit(&pps), unit(&sei), unit(&[0x65, 1, 2])].concat();
        let other = [
            unit(&sps),
            unit(&pps),
            unit(&[0x06, 0x09]),
            unit(&[0x65, 3]),
        ]
        .concat();
        assert_eq!(stitch::parameter_sets(&first), vec![&sps[..], &pps[..]]);
        assert!(stitch::same_parameter_sets(Some(&first), Some(&other)));
        let changed = [unit(&[0x67, 0x4d, 0x00, 0x28]), unit(&pps)].concat();
        assert!(!stitch::same_parameter_sets(Some(&first), Some(&changed)));
        assert!(!stitch::same_parameter_sets(Some(&first), None));
        assert!(!stitch::same_parameter_sets(
            Some(&[0x65, 1]),
            Some(&[0x65, 1])
        ));
    }
}
