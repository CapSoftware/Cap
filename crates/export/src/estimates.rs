use std::{
    collections::{HashMap, VecDeque, hash_map::DefaultHasher},
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use cap_editor::{EditorInstance, SegmentMedia};
use cap_enc_ffmpeg::{EncodedPacket, EncodedPacketStats};
use cap_project::{ProjectConfiguration, StudioRecordingMeta};
use cap_rendering::{FrameWindows, ProjectUniforms, RenderVideoConstants};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    ExporterBase, make_cursor_only_project, settings::ExportSettings, synthesize_default_timeline,
};

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct ExportEstimates {
    pub duration_seconds: f64,
    pub estimated_time_seconds: f64,
    pub estimated_size_mb: f64,
    pub time_range_seconds: [f64; 2],
    pub size_range_mb: [f64; 2],
}

pub(crate) struct SampleTiming {
    frames: Mutex<Vec<(u32, Instant)>>,
    cancelled: AtomicBool,
    packets: Arc<EncodedPacketStats>,
    _temporary_files: Arc<tempfile::TempDir>,
}

impl SampleTiming {
    pub(crate) fn record_frame(&self, frame_number: u32) {
        if let Ok(mut frames) = self.frames.lock() {
            frames.push((frame_number, Instant::now()));
        }
    }

    pub(crate) fn packet_stats(&self) -> Arc<EncodedPacketStats> {
        self.packets.clone()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

struct SampleGuard(Arc<SampleTiming>);

impl Drop for SampleGuard {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Ordering::Release);
    }
}

async fn wait_for_stop(editor: &EditorInstance, cancel: &AtomicBool, deadline: Instant) {
    while !cancel.load(Ordering::Acquire)
        && !editor.export_active.load(Ordering::Acquire)
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct CachedEstimate {
    key: u64,
    created: Instant,
    estimate: ExportEstimates,
}

static CACHE: LazyLock<Mutex<VecDeque<CachedEstimate>>> = LazyLock::new(Mutex::default);
static SAMPLING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static PROFILES: LazyLock<Mutex<HashMap<String, StoredProfile>>> = LazyLock::new(Mutex::default);

struct SampleMediasEntry {
    editor: Weak<EditorInstance>,
    force_ffmpeg: bool,
    medias: Arc<Vec<SegmentMedia>>,
    setup_seconds: f64,
}

static SAMPLE_MEDIAS: LazyLock<Mutex<Vec<SampleMediasEntry>>> = LazyLock::new(Mutex::default);

async fn cached_sample_medias(
    editor: &Arc<EditorInstance>,
    force_ffmpeg: bool,
) -> Result<(Arc<Vec<SegmentMedia>>, f64), String> {
    if let Ok(entries) = SAMPLE_MEDIAS.lock()
        && let Some(entry) = entries.iter().find(|entry| {
            entry.force_ffmpeg == force_ffmpeg
                && entry
                    .editor
                    .upgrade()
                    .is_some_and(|cached| Arc::ptr_eq(&cached, editor))
        })
    {
        return Ok((entry.medias.clone(), entry.setup_seconds));
    }
    let setup_started = Instant::now();
    let medias = Arc::new(
        cap_editor::create_segments_without_audio(
            editor.meta(),
            editor
                .meta()
                .studio_meta()
                .ok_or("Cannot estimate this recording")?,
            force_ffmpeg,
        )
        .await?,
    );
    let setup_seconds = setup_started.elapsed().as_secs_f64();
    if let Ok(mut entries) = SAMPLE_MEDIAS.lock() {
        entries.retain(|entry| entry.editor.strong_count() > 0);
        if let Some(entry) = entries.iter_mut().find(|entry| {
            entry.force_ffmpeg == force_ffmpeg
                && entry
                    .editor
                    .upgrade()
                    .is_some_and(|cached| Arc::ptr_eq(&cached, editor))
        }) {
            entry.medias = medias.clone();
            entry.setup_seconds = setup_seconds;
        } else {
            entries.push(SampleMediasEntry {
                editor: Arc::downgrade(editor),
                force_ffmpeg,
                medias: medias.clone(),
                setup_seconds,
            });
        }
    }
    Ok((medias, setup_seconds))
}

struct PreviewGuard<'a>(&'a AtomicBool);

impl Drop for PreviewGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameTiming {
    Steady,
    GopAmortized,
    Amortized,
}

#[derive(Clone, Copy, Debug)]
struct SamplePlan {
    windows: u32,
    window_frames: u32,
    leading_window: bool,
    timing: FrameTiming,
    keyframe_interval: Option<u32>,
}

struct PassMeasurement<'a> {
    windows: &'a FrameWindows,
    frames: &'a [(u32, Instant)],
    packets: &'a [EncodedPacket],
    started: Instant,
    elapsed_seconds: Option<f64>,
    bytes: Option<f64>,
    plan: SamplePlan,
    total_frames: u32,
    duration_seconds: f64,
}

const WARMUP_FRAMES: usize = 8;
// libx264 accepts ~20 frames (lookahead plus one per frame thread) before
// its input cadence reflects throughput, and the expensive frame after a
// jump between windows surfaces that late as well.
const X264_WARMUP_FRAMES: usize = 30;
const MIN_STEADY_INTERVALS: usize = 6;

pub async fn estimate_export(
    editor: Arc<EditorInstance>,
    project: ProjectConfiguration,
    settings: ExportSettings,
    cancel: Arc<AtomicBool>,
    on_estimate: impl FnMut(ExportEstimates) + Send,
) -> Result<ExportEstimates, String> {
    estimate(editor, project, settings, false, cancel, on_estimate).await
}

/// [`estimate_export`] for an MP4 exported with
/// [`crate::mp4::Mp4ExportSettings::export_prepared_turbo`]: the sample runs
/// through the turbo encoder, so its size and pace are turbo's.
pub async fn estimate_turbo_export(
    editor: Arc<EditorInstance>,
    project: ProjectConfiguration,
    settings: ExportSettings,
    cancel: Arc<AtomicBool>,
    on_estimate: impl FnMut(ExportEstimates) + Send,
) -> Result<ExportEstimates, String> {
    let turbo = matches!(settings, ExportSettings::Mp4(_));
    estimate(editor, project, settings, turbo, cancel, on_estimate).await
}

async fn estimate(
    editor: Arc<EditorInstance>,
    project: ProjectConfiguration,
    settings: ExportSettings,
    turbo: bool,
    cancel: Arc<AtomicBool>,
    mut on_estimate: impl FnMut(ExportEstimates) + Send,
) -> Result<ExportEstimates, String> {
    if cancel.load(Ordering::Acquire) || editor.export_active.load(Ordering::Acquire) {
        return Err("Export estimate cancelled".into());
    }
    if settings.fps() == 0 || settings.fps() > 120 {
        return Err("Invalid export frame rate".into());
    }
    let resolution = match settings {
        ExportSettings::Mp4(settings) => settings.resolution_base,
        ExportSettings::Gif(settings) => settings.resolution_base,
        ExportSettings::Mov(settings) => settings.resolution_base,
    };
    if resolution.x == 0 || resolution.y == 0 {
        return Err("Invalid export resolution".into());
    }
    let mut project = project;
    if settings.cursor_only() {
        project = make_cursor_only_project(project);
    }
    synthesize_default_timeline(&mut project, &editor.recordings);
    cap_project::synchronize_legacy_keyboard(editor.meta(), &mut project);
    cap_project::synchronize_captions(
        &mut project,
        &editor
            .recordings
            .segments
            .iter()
            .map(|segment| segment.display.duration)
            .collect::<Vec<_>>(),
    );
    let duration = project
        .timeline
        .as_ref()
        .map_or(0.0, |timeline| timeline.duration());
    if !duration.is_finite() || duration <= 0.0 {
        return Err("No frames to estimate".into());
    }
    if project.timeline.as_ref().is_some_and(|timeline| {
        timeline
            .segments
            .iter()
            .any(|segment| segment.recording_clip as usize >= editor.segment_medias.len())
    }) {
        return Err("An export clip is still preparing".into());
    }
    let total_frames = (duration * f64::from(settings.fps())).ceil() as u32;
    let key = estimate_key(&editor.project_path, &mut project, &settings, turbo)?;
    if let Ok(cache) = CACHE.lock()
        && let Some(cached) = cache
            .iter()
            .find(|cached| cached.key == key && cached.created.elapsed() < Duration::from_secs(300))
    {
        tracing::debug!(
            target_frames = total_frames,
            "Export estimate served from memory cache"
        );
        return Ok(cached.estimate.clone());
    }
    let target = measured_target(
        &editor.render_constants,
        &project,
        settings,
        duration,
        total_frames,
    );
    let (encoder, family) = encoder_identity(&editor, settings, turbo);
    let studio_meta = editor
        .meta()
        .studio_meta()
        .ok_or("Cannot estimate this recording")?;
    let audio_bytes = if matches!(
        family,
        EncoderFamily::Mp4RateControlled
            | EncoderFamily::Mp4OptimizeFilesize
            | EncoderFamily::Mp4Turbo
    ) {
        export_audio_bytes(&project, &editor.recordings, studio_meta)
    } else {
        0.0
    };
    let profile_key = content_key(&editor, &mut project)?;
    if let Some(profile) = load_stored_profile(&editor.project_path, &profile_key)
        && let Some(variant) = profile
            .variants
            .iter()
            .find(|variant| variant.encoder == encoder)
    {
        let estimate = variant.predict(&target, variant.setup_seconds);
        remember_exact_estimate(key, &estimate);
        tracing::debug!(
            target_frames = total_frames,
            encoder = %encoder,
            "Export estimate predicted from measurement profile"
        );
        return Ok(estimate);
    }
    let _sampling = loop {
        if cancel.load(Ordering::Acquire) || editor.export_active.load(Ordering::Acquire) {
            return Err("Export estimate cancelled".into());
        }
        tokio::select! {
            permit = SAMPLING.acquire() => break permit.map_err(|error| error.to_string())?,
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    };
    if editor.export_active.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
        return Err("Export estimate cancelled".into());
    }
    editor
        .export_preview_active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| "Export preview is busy")?;
    let _guard = PreviewGuard(&editor.export_preview_active);
    let deadline = Instant::now() + Duration::from_secs(20);
    let temp = Arc::new(
        tempfile::Builder::new()
            .prefix("cap-export-estimate-")
            .tempdir()
            .map_err(|error| error.to_string())?,
    );
    let render_constants = editor.render_constants.clone();
    let (sample_medias, setup_seconds) = tokio::select! {
        _ = wait_for_stop(&editor, &cancel, deadline) => return Err("Export estimate cancelled or timed out".into()),
        result = cached_sample_medias(&editor, settings.force_ffmpeg_decoder()) => result?,
    };
    if sample_medias.len() != editor.segment_medias.len() {
        return Err("Recording sources changed during export estimation".into());
    }
    let plan = if turbo {
        turbo_sample_plan(settings)
    } else {
        sample_plan(settings)
    };
    let windows = sample_windows(
        total_frames,
        plan.window_frames,
        plan.windows,
        plan.leading_window,
    );
    let timing = Arc::new(SampleTiming {
        frames: Mutex::default(),
        cancelled: AtomicBool::new(false),
        packets: Arc::default(),
        _temporary_files: temp.clone(),
    });
    let _sample_guard = SampleGuard(timing.clone());
    let base = ExporterBase {
        project_path: editor.project_path.clone(),
        recording_meta: editor.meta().clone(),
        project_config: project.clone(),
        studio_meta: editor
            .meta()
            .studio_meta()
            .ok_or("Cannot estimate this recording")?
            .clone(),
        recordings: editor.recordings.clone(),
        render_constants: render_constants.clone(),
        segments: editor
            .segment_medias
            .iter()
            .zip(sample_medias.iter())
            .map(|(segment, sample)| SegmentMedia {
                audio: sample.audio.clone(),
                system_audio: sample.system_audio.clone(),
                audio_timing_repair: segment.audio_timing_repair,
                cursor: segment.cursor.clone(),
                hover_changes: segment.hover_changes.clone(),
                cursor_timelines: segment.cursor_timelines.clone(),
                keyboard: segment.keyboard.clone(),
                keyboard_offset_secs: segment.keyboard_offset_secs,
                decoders: sample.decoders.clone(),
            })
            .collect(),
        output_path: temp.path().join("sample.mp4"),
        reserved_encoder_path: None,
        streaming_audio: None,
        staged_output: None,
        audio_cancellation: None,
        user_cancellation: None,
        sample_windows: Some(windows.clone()),
        sample_timing: Some(timing.clone()),
        #[cfg(feature = "test-hooks")]
        video_encoder_failure_at: None,
        #[cfg(feature = "test-hooks")]
        turbo_chunk_failure: None,
    };
    let progress_editor = editor.clone();
    let progress_cancel = cancel.clone();
    let on_progress = move |_| {
        !progress_cancel.load(Ordering::Acquire)
            && !progress_editor.export_active.load(Ordering::Acquire)
            && Instant::now() < deadline
    };
    let started = Instant::now();
    let export = async {
        match settings {
            ExportSettings::Mp4(settings) if turbo => {
                crate::mp4::turbo::export_sampled(settings, base, on_progress).await
            }
            ExportSettings::Mp4(settings) => settings.export(base, on_progress).await,
            ExportSettings::Gif(settings) => settings.export(base, on_progress).await,
            ExportSettings::Mov(settings) => settings.export(base, on_progress).await,
        }
    };
    tokio::pin!(export);
    let summarize = |measurement: &PassMeasurement| -> Result<ExportEstimates, String> {
        let mut estimate = summarize_pass(measurement)?;
        add_audio_bytes(&mut estimate, audio_bytes);
        add_setup_seconds(&mut estimate, setup_seconds);
        Ok(estimate)
    };
    let mut interim: Option<(usize, ExportEstimates)> = None;
    let mut ticker = tokio::time::interval(Duration::from_millis(150));
    let path = loop {
        tokio::select! {
            _ = wait_for_stop(&editor, &cancel, deadline) => {
                if let Some((_, estimate)) = interim
                    && !cancel.load(Ordering::Acquire)
                    && !editor.export_active.load(Ordering::Acquire)
                {
                    return Ok(estimate);
                }
                return Err("Export estimate cancelled or timed out".into());
            }
            result = &mut export => break result?,
            _ = ticker.tick() => {
                if plan.timing == FrameTiming::Amortized {
                    continue;
                }
                let frames = timing.frames.lock().map_err(|error| error.to_string())?.clone();
                let completed = completed_windows(&windows, &frames);
                if completed > 0 && interim.as_ref().is_none_or(|(reported, _)| completed > *reported) {
                    let packets = timing.packets.snapshot();
                    let estimate = summarize(&PassMeasurement {
                        windows: &windows,
                        frames: &frames,
                        packets: &packets,
                        started,
                        elapsed_seconds: None,
                        bytes: None,
                        plan,
                        total_frames,
                        duration_seconds: duration,
                    })?;
                    on_estimate(estimate.clone());
                    interim = Some((completed, estimate));
                }
            }
        }
    };
    let elapsed = started.elapsed().as_secs_f64();
    let frames = timing
        .frames
        .lock()
        .map_err(|error| error.to_string())?
        .clone();
    if frames.len() != windows.len() as usize {
        return Err("Export sample did not render every frame".into());
    }
    let bytes = std::fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .len() as f64;
    let packets = timing.packets.snapshot();
    tracing::debug!(
        windows = ?windows.windows(),
        elapsed_seconds = elapsed,
        bytes,
        video_packets = packets.len(),
        key_packets = packets.iter().filter(|packet| packet.key).count(),
        packet_bytes = ?packets
            .iter()
            .map(|packet| if packet.key { -(packet.bytes as i64) } else { packet.bytes as i64 })
            .collect::<Vec<_>>(),
        intervals_ms = ?frames
            .windows(2)
            .map(|pair| pair[1].1.saturating_duration_since(pair[0].1).as_millis())
            .collect::<Vec<_>>(),
        "Measured export sample"
    );
    if cancel.load(Ordering::Acquire) || editor.export_active.load(Ordering::Acquire) {
        return Err("Export estimate cancelled".into());
    }
    let measurement = PassMeasurement {
        windows: &windows,
        frames: &frames,
        packets: &packets,
        started,
        elapsed_seconds: Some(elapsed),
        bytes: Some(bytes),
        plan,
        total_frames,
        duration_seconds: duration,
    };
    let estimate = summarize(&measurement)?;
    remember_exact_estimate(key, &estimate);
    if let Ok(variant) = build_measurement_variant(
        &measurement,
        encoder,
        family,
        target,
        setup_seconds,
        audio_bytes,
    ) {
        let mut profile =
            load_stored_profile(&editor.project_path, &profile_key).unwrap_or_else(|| {
                StoredProfile {
                    version: PROFILE_VERSION,
                    content_key: profile_key.clone(),
                    variants: Vec::new(),
                }
            });
        profile
            .variants
            .retain(|existing| existing.encoder != variant.encoder);
        profile.variants.push(variant);
        save_stored_profile(&editor.project_path, &profile);
    }
    Ok(estimate)
}

// Hardware H.264 sessions reach a steady cadence after a handful of frames,
// so several short windows spread over the timeline capture zoom, camera and
// scene variation cheaply. libx264 (optimize_filesize) stalls once per GOP
// on its keyframe decision, so each window spans a whole GOP after the
// warm-up and is timed by amortising over that span. gifski buffers ~30
// frames before its input cadence reflects throughput and finishes the
// remainder on `finish`, so only one long window timed end-to-end is honest.
fn sample_plan(settings: ExportSettings) -> SamplePlan {
    let fps = settings.fps();
    let keyframe_interval = keyframe_interval_frames(settings);
    match settings {
        ExportSettings::Gif(_) => SamplePlan {
            windows: 1,
            window_frames: 60,
            leading_window: false,
            timing: FrameTiming::Amortized,
            keyframe_interval,
        },
        ExportSettings::Mp4(settings) if settings.optimize_filesize => SamplePlan {
            windows: 3,
            window_frames: keyframe_interval.unwrap_or(fps * 2) + X264_WARMUP_FRAMES as u32,
            leading_window: false,
            timing: FrameTiming::GopAmortized,
            keyframe_interval,
        },
        ExportSettings::Mp4(_) | ExportSettings::Mov(_) => SamplePlan {
            windows: 4,
            window_frames: (fps / 2).max(32),
            leading_window: true,
            timing: FrameTiming::Steady,
            keyframe_interval,
        },
    }
}

/// The turbo encoder is libx264 whether or not the file size is optimized,
/// so every turbo sample spans a GOP the way an optimized one does.
fn turbo_sample_plan(settings: ExportSettings) -> SamplePlan {
    let keyframe_interval = keyframe_interval_frames(settings);
    SamplePlan {
        windows: 3,
        window_frames: keyframe_interval.unwrap_or(settings.fps() * 2) + X264_WARMUP_FRAMES as u32,
        leading_window: false,
        timing: FrameTiming::GopAmortized,
        keyframe_interval,
    }
}

fn keyframe_interval_frames(settings: ExportSettings) -> Option<u32> {
    match settings {
        ExportSettings::Mp4(settings) => Some(
            (f64::from(cap_enc_ffmpeg::h264::DEFAULT_KEYFRAME_INTERVAL_SECS)
                * f64::from(settings.fps))
            .round()
            .max(1.0) as u32,
        ),
        ExportSettings::Gif(_) | ExportSettings::Mov(_) => None,
    }
}

// Windows are centred in equal strata of the timeline. A leading window at
// frame 0 opens the pass without a decoder seek and absorbs the hardware
// encoder's warm-up GOP; libx264 windows stay spread because CRF sizes
// depend on content and recordings often open on a static screen.
fn sample_windows(
    total_frames: u32,
    window_frames: u32,
    window_count: u32,
    leading_window: bool,
) -> FrameWindows {
    let count = window_frames.max(2);
    let windows = window_count.max(1);
    if total_frames <= count.saturating_mul(windows) {
        return FrameWindows::all(total_frames);
    }
    let leading = (leading_window && windows > 1).then_some(0..count);
    let spread = if leading.is_some() {
        windows - 1
    } else {
        windows
    };
    FrameWindows::new(
        leading
            .into_iter()
            .chain((0..spread).map(|index| {
                let stratum = total_frames / spread;
                let start = index * stratum + (stratum - count) / 2;
                start..start + count
            }))
            .collect(),
    )
}

// Frames are recorded in encode order, so window k's frames are the run that
// follows the runs of windows 0..k. A window counts as complete once every
// one of its frames has been encoded.
fn window_runs<'a>(
    windows: &FrameWindows,
    frames: &'a [(u32, Instant)],
) -> Vec<&'a [(u32, Instant)]> {
    let mut runs = Vec::new();
    let mut offset = 0usize;
    for window in windows.windows() {
        let len = (window.end - window.start) as usize;
        let Some(run) = frames.get(offset..offset + len) else {
            break;
        };
        runs.push(run);
        offset += len;
    }
    runs
}

fn completed_windows(windows: &FrameWindows, frames: &[(u32, Instant)]) -> usize {
    window_runs(windows, frames).len()
}

// The renderer runs ahead by the channel depth before the encoder opens and
// a jump between windows re-seeks the decoders, so the first intervals of a
// window are not representative, and the final frames of the pass flush
// faster than steady state. Spikes inside the span stay in: decoding a
// source keyframe stalls the pipeline every source GOP, and a real export
// pays that just as often.
fn steady_frame_time(run: &[(u32, Instant)]) -> Option<f64> {
    span_frame_time(run, WARMUP_FRAMES, 2)
}

fn span_frame_time(run: &[(u32, Instant)], skip_first: usize, skip_last: usize) -> Option<f64> {
    let span = run.get(skip_first..run.len().saturating_sub(skip_last))?;
    (span.len() > MIN_STEADY_INTERVALS).then(|| {
        span[span.len() - 1]
            .1
            .saturating_duration_since(span[0].1)
            .as_secs_f64()
            / (span.len() - 1) as f64
    })
}

fn gop_frame_time(run: &[(u32, Instant)]) -> Option<f64> {
    span_frame_time(run, X264_WARMUP_FRAMES, 0)
}

fn window_frame_time(run: &[(u32, Instant)], timing: FrameTiming) -> Option<f64> {
    match timing {
        FrameTiming::Steady => steady_frame_time(run),
        FrameTiming::GopAmortized => gop_frame_time(run),
        FrameTiming::Amortized => None,
    }
}

fn pass_end(frames: &[(u32, Instant)], started: Instant, elapsed_seconds: Option<f64>) -> Instant {
    elapsed_seconds.map_or_else(
        || frames.last().map_or(started, |(_, at)| *at),
        |elapsed| started + Duration::from_secs_f64(elapsed),
    )
}

fn amortized_frame_time(
    frames: &[(u32, Instant)],
    started: Instant,
    elapsed_seconds: Option<f64>,
) -> f64 {
    let first = frames.first().map_or(started, |(_, at)| *at);
    pass_end(frames, started, elapsed_seconds)
        .saturating_duration_since(first)
        .as_secs_f64()
        / frames.len().saturating_sub(1).max(1) as f64
}

// A real export pays the pipeline start-up and the final flush once; the
// seeks between sample windows are not part of it, so the fixed cost is
// measured around the sampled frames rather than as the whole pass.
fn fixed_seconds(frames: &[(u32, Instant)], started: Instant, elapsed_seconds: Option<f64>) -> f64 {
    let (Some((_, first)), Some((_, last))) = (frames.first(), frames.last()) else {
        return elapsed_seconds.unwrap_or(0.0);
    };
    first.saturating_duration_since(started).as_secs_f64()
        + pass_end(frames, started, elapsed_seconds)
            .saturating_duration_since(*last)
            .as_secs_f64()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct VideoSizeModel {
    key_spacing: f64,
    key_bytes: f64,
    delta_bytes: f64,
}

impl VideoSizeModel {
    // Encoders given an explicit GOP (libx264, NVENC, QSV, AMF, MF) follow it,
    // and a second keyframe inside a short window there is a one-off scene cut
    // that must not be extrapolated across the timeline. VideoToolbox is not
    // given a GOP and emits keyframes on FFmpeg's default 12-frame cadence,
    // which shows as a measured spacing far below the configured interval;
    // its rate control also over-spends on the first GOP of a fresh session
    // (a real export shows the same fat first GOP), so only packets from the
    // second keyframe onward describe the rest of the file. The first packet
    // after a jump between windows carries a whole new picture and is skipped.
    fn fit(
        packets: &[EncodedPacket],
        window_starts: &[usize],
        keyframe_interval: Option<u32>,
    ) -> Option<Self> {
        let keys: Vec<usize> = packets
            .iter()
            .enumerate()
            .filter_map(|(index, packet)| packet.key.then_some(index))
            .collect();
        let measured = (keys.len() >= 2)
            .then(|| (keys[keys.len() - 1] - keys[0]) as f64 / (keys.len() - 1) as f64);
        let configured = keyframe_interval
            .filter(|interval| *interval > 1)
            .map(f64::from);
        let (key_spacing, skip_first_gop) = match (measured, configured) {
            (Some(measured), Some(configured)) if measured * 2.0 <= configured => (measured, true),
            (_, Some(configured)) => (configured, false),
            (Some(measured), None) => (measured, false),
            (None, None) => return None,
        };
        let first_considered = if skip_first_gop { keys[1] } else { 0 };
        let (key_count, key_bytes, delta_count, delta_bytes) = packets
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                *index >= first_considered && (*index == 0 || !window_starts.contains(index))
            })
            .fold(
                (0u64, 0u64, 0u64, 0u64),
                |(keys, key_bytes, deltas, delta_bytes), (_, packet)| {
                    if packet.key {
                        (keys + 1, key_bytes + packet.bytes, deltas, delta_bytes)
                    } else {
                        (keys, key_bytes, deltas + 1, delta_bytes + packet.bytes)
                    }
                },
            );
        if key_count == 0 {
            return None;
        }
        Some(Self {
            key_spacing,
            key_bytes: key_bytes as f64 / key_count as f64,
            delta_bytes: if delta_count > 0 {
                delta_bytes as f64 / delta_count as f64
            } else {
                0.0
            },
        })
    }

    fn bytes_for(&self, total_frames: f64) -> f64 {
        let keys = (total_frames / self.key_spacing.max(1.0))
            .ceil()
            .min(total_frames);
        self.key_bytes * keys + self.delta_bytes * (total_frames - keys)
    }
}

const PROFILE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum EncoderFamily {
    Mp4RateControlled,
    Mp4OptimizeFilesize,
    Mp4Turbo,
    Gif,
    Mov,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct MeasuredTarget {
    fps: u32,
    output_width: u32,
    output_height: u32,
    bpp: Option<f32>,
    keyframe_interval: Option<u32>,
    duration_seconds: f64,
    total_frames: u32,
}

impl MeasuredTarget {
    fn output_pixels(&self) -> f64 {
        f64::from(self.output_width) * f64::from(self.output_height)
    }

    fn matches(&self, other: &Self) -> bool {
        self.fps == other.fps
            && self.output_width == other.output_width
            && self.output_height == other.output_height
            && self.bpp.map(f32::to_bits) == other.bpp.map(f32::to_bits)
            && self.keyframe_interval == other.keyframe_interval
            && self.total_frames == other.total_frames
            && (self.duration_seconds - other.duration_seconds).abs() < 1e-6
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WindowProfile {
    frame_time_seconds: Option<f64>,
    model: Option<VideoSizeModel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MeasurementVariant {
    encoder: String,
    family: EncoderFamily,
    reference: MeasuredTarget,
    fixed_seconds: f64,
    amortized_frame_time: f64,
    other_bytes_per_frame: f64,
    video_bytes_per_frame: f64,
    audio_bytes: f64,
    pooled: Option<VideoSizeModel>,
    windows: Vec<WindowProfile>,
    reference_estimate: ExportEstimates,
    setup_seconds: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredProfile {
    version: u32,
    content_key: String,
    variants: Vec<MeasurementVariant>,
}

struct StableKey {
    first: u64,
    second: u64,
}

impl StableKey {
    fn new() -> Self {
        Self {
            first: 0xcbf2_9ce4_8422_2325,
            second: 0x9e37_79b9_7f4a_7c15 ^ 0xcbf2_9ce4_8422_2325,
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.first ^= u64::from(byte);
            self.first = self.first.wrapping_mul(0x0000_0100_0000_01b3);
            self.second ^= u64::from(byte).rotate_left(1);
            self.second = self.second.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn write_str(&mut self, value: &str) {
        self.write(&(value.len() as u64).to_le_bytes());
        self.write(value.as_bytes());
    }

    fn finish(self) -> String {
        format!("{:016x}{:016x}", self.first, self.second)
    }
}

#[cfg(not(test))]
fn default_profile_cache_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("Cap").join("estimate-profiles");
    }
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
        && !cache.is_empty()
    {
        return PathBuf::from(cache).join("cap").join("estimate-profiles");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        #[cfg(target_os = "macos")]
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("Cap")
                .join("estimate-profiles");
        }
        #[cfg(not(target_os = "macos"))]
        {
            return PathBuf::from(home)
                .join(".cache")
                .join("cap")
                .join("estimate-profiles");
        }
    }
    std::env::temp_dir().join("cap-estimate-profiles")
}

fn profile_dir(project_path: &Path) -> PathBuf {
    if let Some(root) = std::env::var_os("CAP_ESTIMATE_CACHE_DIR")
        && !root.is_empty()
    {
        return PathBuf::from(root);
    }
    // Keep unit tests isolated in their temp fixture project; production keeps
    // measurement profiles in the OS cache directory rather than writing new
    // sidecar files into user project folders.
    #[cfg(test)]
    {
        project_path.join("derived").join("estimate-profiles")
    }
    #[cfg(not(test))]
    {
        let _ = project_path;
        default_profile_cache_dir()
    }
}

fn profile_path(project_path: &Path, content_key: &str) -> PathBuf {
    profile_dir(project_path).join(format!("v{PROFILE_VERSION}-{content_key}.json"))
}

fn load_stored_profile(project_path: &Path, content_key: &str) -> Option<StoredProfile> {
    if let Ok(profiles) = PROFILES.lock()
        && let Some(profile) = profiles.get(content_key)
    {
        return Some(profile.clone());
    }
    let bytes = fs::read(profile_path(project_path, content_key)).ok()?;
    let profile: StoredProfile = serde_json::from_slice(&bytes).ok()?;
    if profile.version != PROFILE_VERSION || profile.content_key != content_key {
        return None;
    }
    if let Ok(mut profiles) = PROFILES.lock() {
        profiles.insert(content_key.to_string(), profile.clone());
    }
    Some(profile)
}

fn save_stored_profile(project_path: &Path, profile: &StoredProfile) {
    if let Ok(mut profiles) = PROFILES.lock() {
        profiles.insert(profile.content_key.clone(), profile.clone());
    }
    let path = profile_path(project_path, &profile.content_key);
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(profile) else {
        return;
    };
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    if fs::write(&temp, bytes).is_err() {
        return;
    }
    if fs::rename(&temp, &path).is_err() {
        let _ = fs::remove_file(&temp);
    }
}

fn fingerprint_media(key: &mut StableKey, meta: &cap_project::RecordingMeta) {
    let Some(studio) = meta.studio_meta() else {
        return;
    };
    let mut add_file = |path: &Path| {
        key.write_str(&path.to_string_lossy());
        match fs::metadata(path) {
            Ok(metadata) => {
                key.write(&metadata.len().to_le_bytes());
                if let Ok(modified) = metadata.modified()
                    && let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH)
                {
                    key.write(&duration.as_secs().to_le_bytes());
                    key.write(&duration.subsec_nanos().to_le_bytes());
                }
            }
            Err(_) => key.write(&[0]),
        }
    };
    let mut add_video = |video: &cap_project::VideoMeta| {
        add_file(&meta.path(&video.path));
    };
    match studio {
        StudioRecordingMeta::SingleSegment { segment } => {
            add_video(&segment.display);
            if let Some(camera) = &segment.camera {
                add_video(camera);
            }
        }
        StudioRecordingMeta::MultipleSegments { inner } => {
            for segment in &inner.segments {
                add_video(&segment.display);
                if let Some(camera) = &segment.camera {
                    add_video(camera);
                }
            }
        }
    }
}

fn content_key(
    editor: &EditorInstance,
    project: &mut ProjectConfiguration,
) -> Result<String, String> {
    let markers = std::mem::take(&mut project.markers);
    let serialized = serde_json::to_vec(&*project);
    project.markers = markers;
    let serialized = serialized.map_err(|error| error.to_string())?;
    let mut key = StableKey::new();
    key.write_str(&editor.project_path.to_string_lossy());
    key.write(&serialized);
    if project.screen_enhancement.enabled {
        key.write(
            &project
                .screen_enhancement
                .effective_strength()
                .to_bits()
                .to_le_bytes(),
        );
    }
    let meta = editor.meta();
    key.write_str(&serde_json::to_string(&meta.studio_meta()).map_err(|error| error.to_string())?);
    fingerprint_media(&mut key, meta);
    Ok(key.finish())
}

fn resolution_base(settings: ExportSettings) -> cap_project::XY<u32> {
    match settings {
        ExportSettings::Mp4(settings) => settings.resolution_base,
        ExportSettings::Gif(settings) => settings.resolution_base,
        ExportSettings::Mov(settings) => settings.resolution_base,
    }
}

fn measured_target(
    render_constants: &RenderVideoConstants,
    project: &ProjectConfiguration,
    settings: ExportSettings,
    duration_seconds: f64,
    total_frames: u32,
) -> MeasuredTarget {
    let (output_width, output_height) = ProjectUniforms::get_output_size(
        &render_constants.options,
        project,
        resolution_base(settings),
    );
    let bpp = match settings {
        ExportSettings::Mp4(settings) => Some(settings.effective_bpp()),
        ExportSettings::Gif(_) | ExportSettings::Mov(_) => None,
    };
    MeasuredTarget {
        fps: settings.fps(),
        output_width,
        output_height,
        bpp,
        keyframe_interval: keyframe_interval_frames(settings),
        duration_seconds,
        total_frames,
    }
}

fn encoder_signature(
    settings: ExportSettings,
    turbo: bool,
    adapter_name: &str,
    is_software_adapter: bool,
) -> (String, EncoderFamily) {
    let (family, optimize, quality) = match settings {
        ExportSettings::Mp4(settings) if turbo => (
            EncoderFamily::Mp4Turbo,
            settings.optimize_filesize,
            String::new(),
        ),
        ExportSettings::Mp4(settings) if settings.optimize_filesize => {
            (EncoderFamily::Mp4OptimizeFilesize, true, String::new())
        }
        ExportSettings::Mp4(_) => (EncoderFamily::Mp4RateControlled, false, String::new()),
        ExportSettings::Gif(settings) => {
            (EncoderFamily::Gif, false, format!("{:?}", settings.quality))
        }
        ExportSettings::Mov(_) => (EncoderFamily::Mov, false, String::new()),
    };
    let identity = format!(
        "family={family:?};turbo={turbo};optimize={optimize};quality={quality};adapter={adapter_name};software={is_software_adapter};force_ffmpeg={};version={}",
        settings.force_ffmpeg_decoder(),
        env!("CARGO_PKG_VERSION"),
    );
    (identity, family)
}

fn encoder_identity(
    editor: &EditorInstance,
    settings: ExportSettings,
    turbo: bool,
) -> (String, EncoderFamily) {
    encoder_signature(
        settings,
        turbo,
        editor.render_constants.adapter_name(),
        editor.render_constants.is_software_adapter,
    )
}

const EXPORT_AUDIO_BYTES_PER_SECOND: f64 = 24_000.0;

fn export_audio_duration_seconds(
    project: &ProjectConfiguration,
    recordings: &cap_rendering::ProjectRecordingsMeta,
    studio: &StudioRecordingMeta,
) -> f64 {
    let Some(timeline) = &project.timeline else {
        return 0.0;
    };
    let project_duration = timeline.duration();
    if project_duration <= 0.0 {
        return 0.0;
    }
    let recording_duration = if project.audio.mute {
        0.0
    } else {
        match studio {
            StudioRecordingMeta::SingleSegment { segment } => segment
                .audio
                .as_ref()
                .and_then(|_| recordings.segments.first())
                .and_then(|recordings| recordings.mic.as_ref())
                .map_or(0.0, |audio| audio.duration),
            StudioRecordingMeta::MultipleSegments { inner } => recordings
                .segments
                .iter()
                .enumerate()
                .filter(|(index, _)| {
                    inner.segments.get(*index).is_some_and(|segment| {
                        segment.mic.is_some() || segment.usable_system_audio().is_some()
                    })
                })
                .map(|(_, recordings)| {
                    recordings
                        .mic
                        .as_ref()
                        .map_or(0.0, |audio| audio.duration)
                        .max(
                            recordings
                                .system_audio
                                .as_ref()
                                .map_or(0.0, |audio| audio.duration),
                        )
                })
                .sum(),
        }
    };
    let music_duration = timeline
        .audio_segments
        .iter()
        .filter(|segment| {
            segment.enabled && segment.end > segment.start && segment.volume_db > -60.0
        })
        .map(|segment| (segment.end.min(project_duration) - segment.start.max(0.0)).max(0.0))
        .fold(0.0, f64::max);
    recording_duration
        .max(music_duration)
        .min(project_duration)
        .max(0.0)
}

fn export_audio_bytes(
    project: &ProjectConfiguration,
    recordings: &cap_rendering::ProjectRecordingsMeta,
    studio: &StudioRecordingMeta,
) -> f64 {
    export_audio_duration_seconds(project, recordings, studio) * EXPORT_AUDIO_BYTES_PER_SECOND
}

fn add_audio_bytes(estimate: &mut ExportEstimates, audio_bytes: f64) {
    let megabytes = audio_bytes / (1024.0 * 1024.0);
    if megabytes <= 0.0 {
        return;
    }
    estimate.estimated_size_mb += megabytes;
    estimate.size_range_mb[0] += megabytes;
    estimate.size_range_mb[1] += megabytes;
}

fn rate_multiplier(fps: u32) -> f64 {
    let fps = f64::from(fps);
    ((fps - 30.0).max(0.0) * 0.6) + fps.min(30.0)
}

fn turbo_quality_shift(fps: u32) -> f64 {
    let fps = f64::from(fps);
    if fps >= 30.0 {
        -3.0 * ((fps - 30.0) / 30.0).min(1.0)
    } else {
        2.0 * ((30.0 - fps) / 15.0).min(1.0)
    }
}

fn scaled_model(model: &VideoSizeModel, byte_scale: f64, key_spacing: f64) -> VideoSizeModel {
    VideoSizeModel {
        key_spacing: key_spacing.max(1.0),
        key_bytes: model.key_bytes * byte_scale,
        delta_bytes: model.delta_bytes * byte_scale,
    }
}

fn spread_range(values: &[f64], center: f64) -> [f64; 2] {
    let mean = values.iter().sum::<f64>() / values.len().max(1) as f64;
    let deviation = (values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / values.len().saturating_sub(1).max(1) as f64)
        .sqrt();
    [
        values
            .iter()
            .copied()
            .fold(center - deviation, f64::min)
            .max(0.0),
        values.iter().copied().fold(center + deviation, f64::max),
    ]
}

fn add_setup_seconds(estimate: &mut ExportEstimates, setup_seconds: f64) {
    estimate.estimated_time_seconds += setup_seconds;
    for seconds in &mut estimate.time_range_seconds {
        *seconds += setup_seconds;
    }
}

impl MeasurementVariant {
    fn predict(&self, target: &MeasuredTarget, setup_seconds: f64) -> ExportEstimates {
        if self.reference.matches(target) {
            let mut estimate = self.reference_estimate.clone();
            add_setup_seconds(&mut estimate, setup_seconds);
            return estimate;
        }
        let reference_pixels = self.reference.output_pixels();
        let pixel_scale = if reference_pixels > 0.0 {
            target.output_pixels() / reference_pixels
        } else {
            1.0
        };
        let bpp_ratio = match (self.reference.bpp, target.bpp) {
            (Some(reference), Some(target)) if reference > 0.0 && target > 0.0 => {
                f64::from(target / reference)
            }
            _ => 1.0,
        };
        let byte_scale = match self.family {
            EncoderFamily::Mp4RateControlled => {
                let rate = rate_multiplier(target.fps) / rate_multiplier(self.reference.fps);
                pixel_scale
                    * bpp_ratio
                    * rate
                    * (f64::from(self.reference.fps) / f64::from(target.fps))
            }
            EncoderFamily::Mp4OptimizeFilesize => pixel_scale * bpp_ratio.powf(0.65),
            EncoderFamily::Mp4Turbo => {
                let fps_quality = 2f64.powf(
                    (turbo_quality_shift(self.reference.fps) - turbo_quality_shift(target.fps))
                        / 6.0,
                );
                pixel_scale * bpp_ratio.powf(0.4) * fps_quality
            }
            EncoderFamily::Gif | EncoderFamily::Mov => pixel_scale,
        };
        let time_scale = pixel_scale * bpp_ratio.powf(0.15);
        let configured_libx264 = matches!(self.reference.keyframe_interval, Some(configured)
            if self.pooled.is_some_and(|model| model.key_spacing * 2.0 > f64::from(configured)));
        let hardware_cadence = self.reference.keyframe_interval.is_some() && !configured_libx264;
        let target_spacing = |model: &VideoSizeModel| {
            if configured_libx264 {
                target
                    .keyframe_interval
                    .map_or(model.key_spacing, f64::from)
            } else if hardware_cadence {
                self.pooled
                    .map_or(model.key_spacing, |pooled| pooled.key_spacing)
            } else {
                model.key_spacing
            }
        };
        let total = f64::from(target.total_frames);
        let other_per_frame = self.other_bytes_per_frame;
        let audio_bytes = self.audio_bytes;
        let linear_bytes = self.video_bytes_per_frame * byte_scale * total;
        let size_bytes = self.pooled.as_ref().map_or(linear_bytes, |model| {
            scaled_model(model, byte_scale, target_spacing(model)).bytes_for(total)
        }) + other_per_frame * total
            + audio_bytes;
        let sizes: Vec<f64> = if self.pooled.is_some() {
            self.windows
                .iter()
                .filter_map(|window| {
                    window.model.as_ref().map(|model| {
                        (scaled_model(model, byte_scale, target_spacing(model)).bytes_for(total)
                            + other_per_frame * total
                            + audio_bytes)
                            / (1024.0 * 1024.0)
                    })
                })
                .collect()
        } else {
            vec![size_bytes / (1024.0 * 1024.0)]
        };
        let fixed = self.fixed_seconds;
        let times: Vec<f64> = {
            let window_times: Vec<f64> = self
                .windows
                .iter()
                .filter_map(|window| {
                    window
                        .frame_time_seconds
                        .map(|seconds| fixed + seconds * time_scale * total)
                })
                .collect();
            if window_times.is_empty() {
                vec![fixed + self.amortized_frame_time * time_scale * total]
            } else {
                window_times
            }
        };
        let size_mb = size_bytes / (1024.0 * 1024.0);
        let time = times.iter().sum::<f64>() / times.len().max(1) as f64;
        ExportEstimates {
            duration_seconds: target.duration_seconds,
            estimated_time_seconds: time + setup_seconds,
            estimated_size_mb: size_mb,
            time_range_seconds: {
                let mut range = spread_range(&times, time);
                range[0] += setup_seconds;
                range[1] += setup_seconds;
                range
            },
            size_range_mb: if sizes.is_empty() {
                [size_mb, size_mb]
            } else {
                spread_range(&sizes, size_mb)
            },
        }
    }
}

fn build_measurement_variant(
    measurement: &PassMeasurement,
    encoder: String,
    family: EncoderFamily,
    reference: MeasuredTarget,
    setup_seconds: f64,
    audio_bytes: f64,
) -> Result<MeasurementVariant, String> {
    let runs = window_runs(measurement.windows, measurement.frames);
    if runs.is_empty() || reference.total_frames == 0 {
        return Err("Export estimate unavailable".into());
    }
    let measured_frames: usize = runs.iter().map(|run| run.len()).sum();
    let measured_run = &measurement.frames[..measured_frames];
    let fixed = fixed_seconds(
        measured_run,
        measurement.started,
        measurement.elapsed_seconds,
    );
    let amortized = amortized_frame_time(
        measured_run,
        measurement.started,
        measurement.elapsed_seconds,
    );
    let window_starts: Vec<usize> = runs
        .iter()
        .scan(0usize, |offset, run| {
            let start = *offset;
            *offset += run.len();
            Some(start)
        })
        .collect();
    let considered = &measurement.packets[..measurement.packets.len().min(measured_frames)];
    let video_bytes: f64 = considered.iter().map(|packet| packet.bytes as f64).sum();
    let measured = measured_frames as f64;
    let other_per_frame = measurement
        .bytes
        .map_or(0.0, |bytes| (bytes - video_bytes).max(0.0) / measured);
    let pooled = VideoSizeModel::fit(
        considered,
        &window_starts,
        measurement.plan.keyframe_interval,
    );
    let windows = runs
        .iter()
        .zip(&window_starts)
        .map(|(run, start)| {
            let frame_time_seconds = window_frame_time(run, measurement.plan.timing);
            let window_packets = considered.get(*start..(start + run.len()).min(considered.len()));
            let model = window_packets.and_then(|packets| {
                VideoSizeModel::fit(packets, &[], measurement.plan.keyframe_interval)
            });
            WindowProfile {
                frame_time_seconds,
                model,
            }
        })
        .collect();
    let mut reference_estimate = summarize_pass(measurement)?;
    add_audio_bytes(&mut reference_estimate, audio_bytes);
    Ok(MeasurementVariant {
        encoder,
        family,
        reference,
        fixed_seconds: fixed,
        amortized_frame_time: amortized,
        other_bytes_per_frame: other_per_frame,
        video_bytes_per_frame: video_bytes / measured,
        audio_bytes,
        pooled,
        windows,
        reference_estimate,
        setup_seconds,
    })
}

fn remember_exact_estimate(key: u64, estimate: &ExportEstimates) {
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|cached| cached.key != key);
        cache.push_back(CachedEstimate {
            key,
            created: Instant::now(),
            estimate: estimate.clone(),
        });
        while cache.len() > 8 {
            let _ = cache.pop_front();
        }
    }
}

fn summarize_pass(measurement: &PassMeasurement) -> Result<ExportEstimates, String> {
    let PassMeasurement {
        windows,
        frames,
        packets,
        started,
        elapsed_seconds,
        bytes,
        plan,
        total_frames,
        duration_seconds,
    } = *measurement;
    let runs = window_runs(windows, frames);
    if runs.is_empty() || total_frames == 0 {
        return Err("Export estimate unavailable".into());
    }
    let sampled_frames = windows.len();
    let total = f64::from(total_frames);
    if sampled_frames == total_frames
        && let (Some(elapsed), Some(bytes)) = (elapsed_seconds, bytes)
    {
        let size = bytes / (1024.0 * 1024.0);
        return Ok(ExportEstimates {
            duration_seconds,
            estimated_time_seconds: elapsed,
            estimated_size_mb: size,
            time_range_seconds: [elapsed, elapsed],
            size_range_mb: [size, size],
        });
    }
    let measured_frames: usize = runs.iter().map(|run| run.len()).sum();
    let measured_run = &frames[..measured_frames];
    let fixed = fixed_seconds(measured_run, started, elapsed_seconds);
    let frame_times: Vec<f64> = runs
        .iter()
        .filter_map(|run| window_frame_time(run, plan.timing))
        .collect();
    let times: Vec<f64> = if frame_times.is_empty() {
        vec![fixed + amortized_frame_time(measured_run, started, elapsed_seconds) * total]
    } else {
        frame_times
            .iter()
            .map(|seconds_per_frame| fixed + seconds_per_frame * total)
            .collect()
    };
    let window_starts: Vec<usize> = runs
        .iter()
        .scan(0usize, |offset, run| {
            let start = *offset;
            *offset += run.len();
            Some(start)
        })
        .collect();
    let considered_packets = &packets[..packets.len().min(measured_frames)];
    let video_bytes: f64 = considered_packets
        .iter()
        .map(|packet| packet.bytes as f64)
        .sum();
    let measured = measured_frames as f64;
    let other_per_frame = bytes.map_or(0.0, |bytes| (bytes - video_bytes).max(0.0) / measured);
    let pooled = VideoSizeModel::fit(considered_packets, &window_starts, plan.keyframe_interval);
    let linear = || video_bytes / measured * total;
    let size = pooled
        .as_ref()
        .map_or_else(linear, |model| model.bytes_for(total))
        + other_per_frame * total;
    let sizes: Vec<f64> = if pooled.is_some() {
        window_starts
            .iter()
            .zip(&runs)
            .filter_map(|(start, run)| {
                let window_packets = considered_packets
                    .get(*start..(start + run.len()).min(considered_packets.len()))?;
                VideoSizeModel::fit(window_packets, &[], plan.keyframe_interval).map(|model| {
                    (model.bytes_for(total) + other_per_frame * total) / (1024.0 * 1024.0)
                })
            })
            .collect()
    } else {
        vec![size / (1024.0 * 1024.0)]
    };
    let size_mb = size / (1024.0 * 1024.0);
    let time = times.iter().sum::<f64>() / times.len() as f64;
    Ok(ExportEstimates {
        duration_seconds,
        estimated_time_seconds: time,
        estimated_size_mb: size_mb,
        time_range_seconds: spread_range(&times, time),
        size_range_mb: if sizes.is_empty() {
            [size_mb, size_mb]
        } else {
            spread_range(&sizes, size_mb)
        },
    })
}

/// Markers never change an export, so a marker edit keeps the cached estimate.
/// Screen enhancement is never serialized, so it is hashed on its own.
fn estimate_key(
    project_path: &std::path::Path,
    project: &mut ProjectConfiguration,
    settings: &ExportSettings,
    turbo: bool,
) -> Result<u64, String> {
    let markers = std::mem::take(&mut project.markers);
    let serialized = serde_json::to_vec(&(&*project, settings));
    project.markers = markers;
    let mut hasher = DefaultHasher::new();
    project_path.hash(&mut hasher);
    serialized
        .map_err(|error| error.to_string())?
        .hash(&mut hasher);
    if turbo {
        turbo.hash(&mut hasher);
    }
    if project.screen_enhancement.enabled {
        project
            .screen_enhancement
            .effective_strength()
            .to_bits()
            .hash(&mut hasher);
    }
    Ok(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_edits_keep_the_cached_estimate_and_other_edits_do_not() {
        let path = std::path::Path::new("/tmp/project.cap");
        let settings = ExportSettings::Gif(crate::gif::GifExportSettings::default());
        let mut project = ProjectConfiguration::default();
        let base = estimate_key(path, &mut project, &settings, false).unwrap();
        project
            .markers
            .push(cap_project::TimelineMarker::new(0, 1.0));
        assert_eq!(
            estimate_key(path, &mut project, &settings, false).unwrap(),
            base
        );
        assert_eq!(project.markers.len(), 1);
        project.background.padding = 12.0;
        assert_ne!(
            estimate_key(path, &mut project, &settings, false).unwrap(),
            base
        );
    }

    #[test]
    fn screen_enhancement_changes_the_cached_estimate() {
        let path = std::path::Path::new("/tmp/project.cap");
        let settings = ExportSettings::Gif(crate::gif::GifExportSettings::default());
        let mut project = ProjectConfiguration::default();
        let off = estimate_key(path, &mut project, &settings, false).unwrap();
        project.screen_enhancement = cap_project::ScreenEnhancement::on();
        assert_ne!(
            estimate_key(path, &mut project, &settings, false).unwrap(),
            off
        );
        project.screen_enhancement = cap_project::ScreenEnhancement::default();
        assert_eq!(
            estimate_key(path, &mut project, &settings, false).unwrap(),
            off
        );
    }

    fn packet(bytes: u64, key: bool) -> EncodedPacket {
        EncodedPacket { bytes, key }
    }

    fn run(start: u32, intervals_ms: &[u64]) -> Vec<(u32, Instant)> {
        let started = Instant::now();
        let mut at = started;
        std::iter::once((start, started))
            .chain(intervals_ms.iter().enumerate().map(|(index, interval)| {
                at += Duration::from_millis(*interval);
                (start + index as u32 + 1, at)
            }))
            .collect()
    }

    #[test]
    fn steady_timing_skips_the_channel_burst_and_the_flush_but_keeps_stalls() {
        let mut intervals = vec![1u64; WARMUP_FRAMES - 1];
        intervals.extend([7, 7, 7, 31, 7, 7, 7, 7, 7, 7, 7, 7, 1, 1]);
        let frames = run(0, &intervals);
        let steady = window_frame_time(&frames, FrameTiming::Steady).unwrap();
        assert!((steady - 0.101 / 11.0).abs() < 0.0001, "{steady}");
        assert!(window_frame_time(&frames, FrameTiming::GopAmortized).is_none());
        let mut intervals = vec![1u64; X264_WARMUP_FRAMES - 1];
        intervals.extend([7, 7, 7, 31, 7, 7, 7, 7, 7, 7, 7, 7, 1, 1]);
        let gop = window_frame_time(&run(0, &intervals), FrameTiming::GopAmortized).unwrap();
        assert!((gop - 0.11 / 14.0).abs() < 0.0001, "{gop}");
        assert!(window_frame_time(&frames, FrameTiming::Amortized).is_none());
        assert!(window_frame_time(&run(0, &[5, 5, 5, 5]), FrameTiming::Steady).is_none());
        let started = frames[0].1.checked_sub(Duration::from_millis(100)).unwrap();
        let amortized = amortized_frame_time(&frames, started, Some(0.9));
        assert!((amortized - 0.8 / 21.0).abs() < 0.0001, "{amortized}");
    }

    #[test]
    fn window_runs_follow_encode_order_and_stop_at_an_incomplete_window() {
        let windows = FrameWindows::new(vec![0..3, 10..13, 20..23]);
        let mut frames = run(0, &[1, 1]);
        frames.extend(run(11, &[1, 1]));
        frames.extend(run(20, &[1]));
        let runs = window_runs(&windows, &frames);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1][0].0, 11);
        assert_eq!(completed_windows(&windows, &frames[..4]), 1);
        assert_eq!(completed_windows(&windows, &[]), 0);
    }

    #[test]
    fn size_model_uses_the_measured_short_cadence_and_skips_the_fat_first_gop() {
        let mut packets = vec![packet(60_000, true)];
        packets.extend(std::iter::repeat_n(packet(12_000, false), 11));
        packets.push(packet(110_000, true));
        packets.extend(std::iter::repeat_n(packet(3_000, false), 11));
        packets.push(packet(900_000, true));
        packets.extend(std::iter::repeat_n(packet(3_000, false), 11));
        packets.push(packet(110_000, true));
        let model = VideoSizeModel::fit(&packets, &[0, 24], Some(60)).unwrap();
        assert_eq!(model.key_spacing, 12.0);
        assert_eq!(model.key_bytes, 110_000.0);
        assert_eq!(model.delta_bytes, 3_000.0);
        let expected = 110_000.0 * 100.0 + 3_000.0 * 1100.0;
        assert!((model.bytes_for(1200.0) - expected).abs() < 1.0);
    }

    #[test]
    fn size_model_treats_a_lone_scene_cut_as_the_configured_gop() {
        let mut packets = vec![packet(20_000, true)];
        packets.extend(std::iter::repeat_n(packet(2_000, false), 34));
        packets.push(packet(20_000, true));
        packets.extend(std::iter::repeat_n(packet(2_000, false), 30));
        let model = VideoSizeModel::fit(&packets, &[0], Some(60)).unwrap();
        assert_eq!(model.key_spacing, 60.0);
        assert_eq!(model.key_bytes, 20_000.0);
        assert_eq!(model.delta_bytes, 2_000.0);
        assert!(VideoSizeModel::fit(&[], &[], Some(60)).is_none());
        assert!(VideoSizeModel::fit(&[packet(5, false)], &[], None).is_none());
    }

    #[test]
    fn cancellation_keeps_temporary_files_alive_until_the_encoder_stops() {
        let directory = Arc::new(tempfile::tempdir().unwrap());
        let path = directory.path().to_path_buf();
        let timing = Arc::new(SampleTiming {
            frames: Mutex::default(),
            cancelled: AtomicBool::new(false),
            packets: Arc::default(),
            _temporary_files: directory.clone(),
        });
        let guard = SampleGuard(timing.clone());
        drop(directory);
        drop(guard);
        assert!(timing.is_cancelled());
        assert!(path.exists());
        drop(timing);
        assert!(!path.exists());
    }

    #[test]
    fn samples_cover_the_timeline_without_overlapping_or_crossing_the_end() {
        for fps in [10, 15, 30, 60, 120] {
            for total in [1, 15, 59, 60, 181, 10_000, 10_000_000] {
                for (count, window, leading) in [
                    (1, 60, false),
                    (3, fps * 2 + 30, false),
                    (4, (fps / 2).max(32), true),
                ] {
                    let windows = sample_windows(total, window, count, leading);
                    assert!(
                        windows
                            .windows()
                            .iter()
                            .all(|range| range.start < range.end && range.end <= total)
                    );
                    assert!(
                        windows
                            .windows()
                            .windows(2)
                            .all(|pair| pair[0].end <= pair[1].start)
                    );
                    assert!(windows.len() <= (window * count).max(total));
                    if total > window * count {
                        if leading {
                            assert_eq!(windows.first(), Some(0));
                        }
                        assert!(windows.windows().len() as u32 <= count);
                    }
                }
            }
        }
    }

    #[test]
    fn sample_plans_span_a_gop_for_x264_and_stay_short_for_hardware_encoders() {
        let hardware = sample_plan(ExportSettings::Mp4(crate::mp4::Mp4ExportSettings {
            fps: 60,
            resolution_base: cap_project::XY { x: 1920, y: 1080 },
            compression: crate::mp4::ExportCompression::Social,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        }));
        assert_eq!((hardware.windows, hardware.window_frames), (4, 32));
        assert_eq!(hardware.timing, FrameTiming::Steady);
        assert_eq!(hardware.keyframe_interval, Some(120));
        let x264 = sample_plan(ExportSettings::Mp4(crate::mp4::Mp4ExportSettings {
            fps: 30,
            resolution_base: cap_project::XY { x: 1920, y: 1080 },
            compression: crate::mp4::ExportCompression::Social,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: true,
        }));
        assert_eq!((x264.windows, x264.window_frames), (3, 90));
        assert!(!x264.leading_window && hardware.leading_window);
        assert_eq!(x264.timing, FrameTiming::GopAmortized);
    }

    fn plan(timing: FrameTiming) -> SamplePlan {
        SamplePlan {
            windows: 2,
            window_frames: 20,
            leading_window: false,
            timing,
            keyframe_interval: Some(60),
        }
    }

    #[test]
    fn a_pass_that_covers_the_whole_export_reports_measured_totals() {
        let windows = FrameWindows::all(20);
        let frames = run(0, &[10; 19]);
        let estimate = summarize_pass(&PassMeasurement {
            windows: &windows,
            frames: &frames,
            packets: &[],
            started: frames[0].1,
            elapsed_seconds: Some(2.0),
            bytes: Some(1_048_576.0),
            plan: plan(FrameTiming::Steady),
            total_frames: 20,
            duration_seconds: 2.0,
        })
        .unwrap();
        assert_eq!(estimate.estimated_time_seconds, 2.0);
        assert_eq!(estimate.estimated_size_mb, 1.0);
    }

    #[test]
    fn a_sampled_pass_extrapolates_time_per_window_and_size_from_packets() {
        let windows = FrameWindows::new(vec![100..124, 500..524]);
        let mut intervals = vec![1u64; WARMUP_FRAMES - 1];
        intervals.extend([10; 16]);
        let mut frames = run(100, &intervals);
        let mut second = run(500, &intervals);
        let gap = frames[frames.len() - 1].1 + Duration::from_millis(50) - second[0].1;
        for frame in &mut second {
            frame.1 += gap;
        }
        frames.extend(second);
        let mut packets: Vec<EncodedPacket> = Vec::new();
        for window in 0..2 {
            packets.push(packet(if window == 0 { 50_000 } else { 400_000 }, true));
            packets.extend(std::iter::repeat_n(
                packet(if window == 0 { 9_000 } else { 1_000 }, false),
                11,
            ));
            packets.push(packet(100_000, true));
            packets.extend(std::iter::repeat_n(packet(1_000, false), 11));
        }
        let started = frames[0].1.checked_sub(Duration::from_millis(200)).unwrap();
        let estimate = summarize_pass(&PassMeasurement {
            windows: &windows,
            frames: &frames,
            packets: &packets,
            started,
            elapsed_seconds: Some(1.0),
            bytes: Some(
                packets
                    .iter()
                    .map(|packet| packet.bytes as f64)
                    .sum::<f64>()
                    + 48.0 * 100.0,
            ),
            plan: plan(FrameTiming::Steady),
            total_frames: 1240,
            duration_seconds: 41.3,
        })
        .unwrap();
        let fixed = fixed_seconds(&frames, started, Some(1.0));
        assert!(
            (fixed
                - (0.2 + 1.0
                    - frames[frames.len() - 1]
                        .1
                        .saturating_duration_since(started)
                        .as_secs_f64()))
            .abs()
                < 0.001
        );
        assert!(
            (estimate.estimated_time_seconds - (fixed + 0.01 * 1240.0)).abs() < 0.05,
            "{}",
            estimate.estimated_time_seconds
        );
        let keys = (1240.0f64 / 12.0).ceil();
        let expected =
            (100_000.0 * keys + 1_000.0 * (1240.0 - keys) + 100.0 * 1240.0) / (1024.0 * 1024.0);
        assert!(
            (estimate.estimated_size_mb - expected).abs() < 0.01,
            "{} != {expected}",
            estimate.estimated_size_mb
        );
        assert!(estimate.size_range_mb[0] <= estimate.estimated_size_mb);
        assert!(estimate.size_range_mb[1] >= estimate.estimated_size_mb);
    }

    fn sample_variant(family: EncoderFamily) -> (MeasurementVariant, MeasuredTarget) {
        let windows = FrameWindows::new(vec![0..24, 240..264, 480..504]);
        let mut frames = Vec::new();
        for (window_index, start) in [0u32, 240, 480].into_iter().enumerate() {
            let mut intervals = vec![1u64; WARMUP_FRAMES - 1];
            intervals.extend(std::iter::repeat_n(10 + window_index as u64, 16));
            frames.extend(run(start, &intervals));
        }
        let mut packets = Vec::new();
        for index in 0..3 {
            packets.push(packet(if index == 0 { 300_000 } else { 150_000 }, true));
            packets.extend(std::iter::repeat_n(packet(4_000, false), 23));
        }
        let started = frames[0].1.checked_sub(Duration::from_millis(150)).unwrap();
        let bytes =
            packets.iter().map(|packet| packet.bytes).sum::<u64>() as f64 + 24.0 * 3.0 * 2.0;
        let target = MeasuredTarget {
            fps: 30,
            output_width: 1920,
            output_height: 1080,
            bpp: Some(0.15),
            keyframe_interval: None,
            duration_seconds: 48.0,
            total_frames: 1440,
        };
        let plan = SamplePlan {
            windows: 3,
            window_frames: 24,
            leading_window: false,
            timing: FrameTiming::Steady,
            keyframe_interval: None,
        };
        let measurement = PassMeasurement {
            windows: &windows,
            frames: &frames,
            packets: &packets,
            started,
            elapsed_seconds: Some(2.0),
            bytes: Some(bytes),
            plan,
            total_frames: target.total_frames,
            duration_seconds: target.duration_seconds,
        };
        let variant =
            build_measurement_variant(&measurement, "encoder".into(), family, target, 0.25, 0.0)
                .unwrap();
        (variant, target)
    }

    #[test]
    fn prediction_at_reference_settings_reproduces_the_measured_estimate() {
        let (variant, target) = sample_variant(EncoderFamily::Mp4RateControlled);
        let predicted = variant.predict(&target, 0.25);
        let mut expected = variant.reference_estimate.clone();
        add_setup_seconds(&mut expected, 0.25);
        assert!((predicted.estimated_time_seconds - expected.estimated_time_seconds).abs() < 1e-9);
        assert!((predicted.estimated_size_mb - expected.estimated_size_mb).abs() < 1e-9);
        assert_eq!(predicted.time_range_seconds, expected.time_range_seconds);
        assert_eq!(predicted.size_range_mb, expected.size_range_mb);
        let same = variant.predict(&target, variant.setup_seconds);
        assert!((same.estimated_time_seconds - expected.estimated_time_seconds).abs() < 1e-9);
    }

    #[test]
    fn prediction_scales_resolution_bitrate_and_frame_rate() {
        let (variant, reference) = sample_variant(EncoderFamily::Mp4OptimizeFilesize);
        let smaller = MeasuredTarget {
            output_width: 1280,
            output_height: 720,
            ..reference
        };
        let predicted = variant.predict(&smaller, 0.25);
        let ratio = predicted.estimated_size_mb / variant.reference_estimate.estimated_size_mb;
        let pixel_ratio = (1280.0 * 720.0) / (1920.0 * 1080.0);
        assert!(
            (ratio - pixel_ratio).abs() < 0.05,
            "ratio {ratio} vs {pixel_ratio}"
        );
        let faster = variant.predict(&reference, 0.25).estimated_time_seconds;
        let smaller_time = predicted.estimated_time_seconds;
        let fixed = variant.fixed_seconds;
        assert!(
            ((smaller_time - fixed) / (faster - fixed) - pixel_ratio).abs() < 0.05,
            "{smaller_time} {faster} {pixel_ratio}"
        );
        let higher_bpp = MeasuredTarget {
            bpp: Some(0.30),
            ..reference
        };
        assert!(
            variant.predict(&higher_bpp, 0.25).estimated_size_mb
                > variant.reference_estimate.estimated_size_mb * 1.2
        );
        let higher_fps = MeasuredTarget {
            fps: 60,
            keyframe_interval: Some(120),
            total_frames: 2880,
            ..reference
        };
        let fps_predicted = variant.predict(&higher_fps, 0.25);
        assert!(fps_predicted.estimated_time_seconds > faster * 1.5);
        assert!(fps_predicted.estimated_size_mb > variant.reference_estimate.estimated_size_mb);
        assert!((fps_predicted.duration_seconds - reference.duration_seconds).abs() < 1e-9);
    }

    #[test]
    fn rate_controlled_prediction_uses_encoder_bitrate_cadence() {
        let (variant, reference) = sample_variant(EncoderFamily::Mp4RateControlled);
        let higher_fps = MeasuredTarget {
            fps: 60,
            keyframe_interval: Some(120),
            total_frames: 2880,
            ..reference
        };
        let predicted = variant.predict(&higher_fps, 0.25);
        let ratio = predicted.estimated_size_mb / variant.reference_estimate.estimated_size_mb;
        assert!((ratio - 1.6).abs() < 0.12, "ratio {ratio}");
    }

    #[test]
    fn encoder_signatures_separate_formats_modes_and_device() {
        let mp4 = ExportSettings::Mp4(crate::mp4::Mp4ExportSettings {
            fps: 30,
            resolution_base: cap_project::XY::new(1920, 1080),
            compression: crate::mp4::ExportCompression::Social,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        });
        let optimize = ExportSettings::Mp4(crate::mp4::Mp4ExportSettings {
            fps: 30,
            resolution_base: cap_project::XY::new(1920, 1080),
            compression: crate::mp4::ExportCompression::Social,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: true,
        });
        let gif = ExportSettings::Gif(crate::gif::GifExportSettings::default());
        let (mp4_key, mp4_family) = encoder_signature(mp4, false, "gpu", false);
        let (turbo_key, turbo_family) = encoder_signature(mp4, true, "gpu", false);
        let (optimize_key, optimize_family) = encoder_signature(optimize, false, "gpu", false);
        let (gif_key, gif_family) = encoder_signature(gif, false, "gpu", false);
        let (software_key, _) = encoder_signature(mp4, false, "cpu", true);
        assert_eq!(mp4_family, EncoderFamily::Mp4RateControlled);
        assert_eq!(turbo_family, EncoderFamily::Mp4Turbo);
        assert_eq!(optimize_family, EncoderFamily::Mp4OptimizeFilesize);
        assert_eq!(gif_family, EncoderFamily::Gif);
        assert_ne!(mp4_key, turbo_key);
        assert_ne!(mp4_key, optimize_key);
        assert_ne!(mp4_key, gif_key);
        assert_ne!(mp4_key, software_key);
    }

    #[test]
    fn stored_profiles_round_trip_and_ignore_other_versions() {
        let (variant, _) = sample_variant(EncoderFamily::Mp4Turbo);
        let profile = StoredProfile {
            version: PROFILE_VERSION,
            content_key: "profile-test-key".into(),
            variants: vec![variant],
        };
        let json = serde_json::to_vec(&profile).unwrap();
        let decoded: StoredProfile = serde_json::from_slice(&json).unwrap();
        assert_eq!(decoded.content_key, profile.content_key);
        assert_eq!(decoded.variants.len(), 1);
        assert_eq!(decoded.variants[0].family, EncoderFamily::Mp4Turbo);
        let directory = tempfile::tempdir().unwrap();
        save_stored_profile(directory.path(), &profile);
        if let Ok(mut profiles) = PROFILES.lock() {
            profiles.remove("profile-test-key");
        }
        let loaded = load_stored_profile(directory.path(), "profile-test-key").unwrap();
        assert_eq!(loaded.variants[0].reference.fps, 30);
        let path = profile_path(directory.path(), "stale-version-key");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stale = StoredProfile {
            version: PROFILE_VERSION + 1,
            content_key: "stale-version-key".into(),
            variants: Vec::new(),
        };
        std::fs::write(&path, serde_json::to_vec(&stale).unwrap()).unwrap();
        if let Ok(mut profiles) = PROFILES.lock() {
            profiles.remove("stale-version-key");
        }
        assert!(load_stored_profile(directory.path(), "stale-version-key").is_none());
    }
}
