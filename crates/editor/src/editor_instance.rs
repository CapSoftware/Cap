use crate::completed_audio::CompletedAudioHandoff;
use crate::editor;
use crate::playback::{self, PlaybackHandle, PlaybackStartError};
use cap_project::StudioRecordingMeta;
use cap_project::{
    CursorEvents, ProjectConfiguration, RecordingMeta, RecordingMetaInner, TimelineConfiguration,
    TimelineFrameMapping, TimelineSegment, XY,
};
use cap_rendering::{
    CursorEventOrder, HoverChanges, PrecomputedCursorTimeline, ProjectRecordingsMeta,
    ProjectUniforms, RecordingSegmentDecoders, RenderQuality, RenderVideoConstants, RendererLayers,
    SegmentVideoPaths, SharedWgpuDevice, Video, ZoomTransformTimeline, get_duration,
    spring_mass_damper::SpringMassDamperSimulationConfig,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;
use tracing::warn;

pub(super) const PREVIEW_RENDER_MAX_ATTEMPTS: u32 = 3;
pub(super) const PREVIEW_RENDER_RETRY_DELAY_MS: u64 = 120;
const PREVIEW_CURSOR_CACHE_CAPACITY: usize = 2;
const PREVIEW_SCRUB_FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// How long the playhead has to rest before a segment with a kept source
/// video is shown again from that file. Playback and scrubbing stay on
/// `display.mp4`, so they decode exactly what they always did.
const PREVIEW_STILL_SETTLE: Duration = Duration::from_millis(150);

type PreviewRequest = Option<PreviewFrameInstruction>;

struct AtomicCancelGuard(Option<Arc<AtomicBool>>);

impl AtomicCancelGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for AtomicCancelGuard {
    fn drop(&mut self) {
        if let Some(cancel) = self.0.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

// A scrub sends a new request faster than a seek can decode. Abandoning the
// in-flight frame for every newer request starves the preview until the mouse
// stops, so a newer request only wins while a frame was presented recently.
fn preview_frame_overdue(last_presented: Option<Instant>) -> bool {
    last_presented.is_none_or(|at| at.elapsed() >= PREVIEW_SCRUB_FRAME_INTERVAL)
}

fn preview_superseded(
    preview_rx: &watch::Receiver<PreviewRequest>,
    last_presented: Option<Instant>,
) -> bool {
    preview_rx.has_changed().unwrap_or(false) && !preview_frame_overdue(last_presented)
}

async fn preview_superseded_while_fresh(
    mut probe: watch::Receiver<PreviewRequest>,
    last_presented: Option<Instant>,
) {
    if probe.changed().await.is_err() || preview_frame_overdue(last_presented) {
        std::future::pending::<()>().await;
    }
}

async fn preview_changed(mut probe: watch::Receiver<PreviewRequest>) {
    if probe.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn playback_started(mut playing: watch::Receiver<bool>) {
    while !*playing.borrow_and_update() {
        if playing.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn still_interrupted(
    preview: watch::Receiver<PreviewRequest>,
    playing: watch::Receiver<bool>,
) {
    tokio::select! {
        _ = preview_changed(preview) => {}
        _ = playback_started(playing) => {}
    }
}

pub(super) fn cursor_timeline_settings(cursor: &cap_project::CursorConfiguration) -> [u32; 10] {
    let click_spring = cursor.click_spring_config();
    [
        u32::from(cursor.raw),
        cursor.tension.to_bits(),
        cursor.mass.to_bits(),
        cursor.friction.to_bits(),
        click_spring.tension.to_bits(),
        click_spring.mass.to_bits(),
        click_spring.friction.to_bits(),
        u32::from(cursor.interaction_anchors),
        u32::from(cursor.hover_anchors),
        u32::from(cursor.follow == cap_project::CursorFollow::Trailing),
    ]
}

/// Timelines a [`CursorTimelineMemo`] keeps: the current settings and the
/// ones before the last change.
const CURSOR_TIMELINE_MEMO_CAPACITY: usize = 2;

/// One recording segment's smoothed cursor timeline, shared by the paused
/// preview and playback. Building a timeline walks the whole recording, so it
/// is built once per cursor settings and set of hover changes and then handed
/// out again, instead of being rebuilt each time playback starts.
#[derive(Default)]
pub struct CursorTimelineMemo {
    entries: std::sync::Mutex<Vec<CursorTimelineMemoEntry>>,
}

struct CursorTimelineMemoEntry {
    settings: [u32; 10],
    hover_generation: u64,
    timeline: Arc<PrecomputedCursorTimeline>,
}

impl CursorTimelineMemo {
    /// The timeline for these settings, built on the first request. A second
    /// caller asking while it is being built waits for that build.
    pub fn get(
        &self,
        cursor: &CursorEvents,
        hover_changes: &HoverChanges,
        config: &cap_project::CursorConfiguration,
    ) -> Arc<PrecomputedCursorTimeline> {
        let settings = cursor_timeline_settings(config);
        let (hover_generation, hover_times_ms) = hover_changes.snapshot();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = entries.iter().position(|entry| {
            entry.settings == settings && entry.hover_generation == hover_generation
        }) {
            let entry = entries.remove(index);
            let timeline = Arc::clone(&entry.timeline);
            entries.push(entry);
            return timeline;
        }
        if entries.len() == CURSOR_TIMELINE_MEMO_CAPACITY {
            entries.remove(0);
        }
        let timeline = Self::build(cursor, &hover_times_ms, config);
        entries.push(CursorTimelineMemoEntry {
            settings,
            hover_generation,
            timeline: Arc::clone(&timeline),
        });
        timeline
    }

    /// Holds the memo as a build in progress does.
    #[cfg(test)]
    pub(crate) fn hold_for_test(&self) -> impl Drop + '_ {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A timeline built from scratch, as every caller built it before.
    pub fn fresh(
        cursor: &CursorEvents,
        hover_changes: &HoverChanges,
        config: &cap_project::CursorConfiguration,
    ) -> Arc<PrecomputedCursorTimeline> {
        Self::build(cursor, &hover_changes.times_ms(), config)
    }

    fn build(
        cursor: &CursorEvents,
        hover_times_ms: &[f64],
        config: &cap_project::CursorConfiguration,
    ) -> Arc<PrecomputedCursorTimeline> {
        let smoothing = SpringMassDamperSimulationConfig {
            tension: config.tension,
            mass: config.mass,
            friction: config.friction,
        };
        Arc::new(PrecomputedCursorTimeline::new_with_anchors(
            cursor,
            (!config.raw).then_some(smoothing),
            Some(config.click_spring_config()),
            cap_rendering::CursorAnchors::from_config(config),
            hover_times_ms,
        ))
    }
}

#[derive(Default)]
pub(super) struct PreviewCursorCache {
    entries: Vec<PreviewCursorCacheEntry>,
    event_orders: Vec<PreviewCursorOrderEntry>,
}

struct PreviewCursorOrderEntry {
    cursor: Weak<CursorEvents>,
    order: CursorEventOrder,
}

struct PreviewCursorCacheEntry {
    recording_clip: u32,
    cursor: Arc<CursorEvents>,
    hover_generation: u64,
    settings: [u32; 10],
    timeline: Arc<PrecomputedCursorTimeline>,
}

impl PreviewCursorCache {
    pub(super) fn event_order(&mut self, cursor: &Arc<CursorEvents>) -> CursorEventOrder {
        if let Some(index) = self
            .event_orders
            .iter()
            .position(|entry| std::ptr::eq(entry.cursor.as_ptr(), Arc::as_ptr(cursor)))
        {
            let entry = self.event_orders.remove(index);
            let order = entry.order;
            self.event_orders.push(entry);
            return order;
        }

        if self.event_orders.len() == PREVIEW_CURSOR_CACHE_CAPACITY {
            self.event_orders.remove(0);
        }
        let order = CursorEventOrder::new(cursor);
        self.event_orders.push(PreviewCursorOrderEntry {
            cursor: Arc::downgrade(cursor),
            order,
        });
        order
    }

    #[cfg(test)]
    pub(super) fn get(
        &mut self,
        recording_clip: u32,
        cursor: &Arc<CursorEvents>,
        hover_changes: &HoverChanges,
        project: &ProjectConfiguration,
    ) -> Option<Arc<PrecomputedCursorTimeline>> {
        self.get_from(recording_clip, cursor, hover_changes, project, None)
    }

    /// As `get`, taking a timeline this cache does not hold from the
    /// segment's shared memo, so the preview and playback build it once
    /// between them.
    pub(super) fn get_from(
        &mut self,
        recording_clip: u32,
        cursor: &Arc<CursorEvents>,
        hover_changes: &HoverChanges,
        project: &ProjectConfiguration,
        shared: Option<&CursorTimelineMemo>,
    ) -> Option<Arc<PrecomputedCursorTimeline>> {
        if project.cursor.raw
            && !project.timeline.as_ref().is_some_and(|timeline| {
                timeline.style_segments.iter().any(|style| {
                    style.is_active_at(style.start)
                        && style
                            .overrides
                            .cursor
                            .as_ref()
                            .is_some_and(|cursor| !cursor.raw)
                })
            })
        {
            self.entries.clear();
            return None;
        }
        if cursor.moves.is_empty() {
            self.entries
                .retain(|entry| entry.recording_clip != recording_clip);
            return None;
        }

        let settings = cursor_timeline_settings(&project.cursor);
        let (hover_generation, hover_times_ms) = hover_changes.snapshot();

        if let Some(index) = self.entries.iter().position(|entry| {
            entry.recording_clip == recording_clip
                && Arc::ptr_eq(&entry.cursor, cursor)
                && entry.hover_generation == hover_generation
                && entry.settings == settings
        }) {
            let entry = self.entries.remove(index);
            let timeline = Arc::clone(&entry.timeline);
            self.entries.push(entry);
            return Some(timeline);
        }

        self.entries
            .retain(|entry| entry.recording_clip != recording_clip);
        if self.entries.len() == PREVIEW_CURSOR_CACHE_CAPACITY {
            self.entries.remove(0);
        }

        let timeline = match shared {
            Some(shared) => shared.get(cursor, hover_changes, &project.cursor),
            None => CursorTimelineMemo::build(cursor, &hover_times_ms, &project.cursor),
        };
        self.entries.push(PreviewCursorCacheEntry {
            recording_clip,
            cursor: Arc::clone(cursor),
            hover_generation,
            settings,
            timeline: Arc::clone(&timeline),
        });
        Some(timeline)
    }
}

fn refresh_project_snapshot(
    project_rx: &mut watch::Receiver<ProjectConfiguration>,
    snapshot: &mut Arc<ProjectConfiguration>,
) -> Option<Arc<ProjectConfiguration>> {
    let refreshed = {
        let project = project_rx.borrow_and_update();
        if !project.has_changed() {
            return None;
        }
        Arc::new(project.clone())
    };
    Some(std::mem::replace(snapshot, refreshed))
}

fn get_video_duration_fallback(path: &Path) -> Option<f64> {
    tracing::debug!("get_video_duration_fallback called for: {:?}", path);
    let input = match ffmpeg::format::input(path) {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!("get_video_duration_fallback: failed to open input: {}", e);
            return None;
        }
    };

    let container_duration = input.duration();
    tracing::debug!(
        "get_video_duration_fallback: container_duration (raw i64) = {}",
        container_duration
    );
    if container_duration > 0 {
        let secs = container_duration as f64 / 1_000_000.0;
        tracing::debug!(
            "get_video_duration_fallback: returning container duration {} seconds",
            secs
        );
        return Some(secs);
    }

    let stream = input.streams().best(ffmpeg::media::Type::Video)?;
    let stream_duration = stream.duration();
    let time_base = stream.time_base();
    tracing::debug!(
        "get_video_duration_fallback: stream_duration = {}, time_base = {}/{}",
        stream_duration,
        time_base.numerator(),
        time_base.denominator()
    );
    if stream_duration > 0 && time_base.denominator() > 0 {
        let secs =
            stream_duration as f64 * time_base.numerator() as f64 / time_base.denominator() as f64;
        tracing::debug!(
            "get_video_duration_fallback: returning stream duration {} seconds",
            secs
        );
        Some(secs)
    } else {
        tracing::warn!("get_video_duration_fallback: no valid duration found");
        None
    }
}

fn display_video_duration(path: &Path) -> Option<f64> {
    match Video::new(path, 0.0) {
        Ok(v) => Some(v.duration),
        Err(e) => {
            warn!(
                "Failed to load video for duration calculation: {} (path: {}), trying fallback",
                e,
                path.display()
            );
            get_video_duration_fallback(path)
        }
    }
}

pub struct EditorInstance {
    preparing_adoption: std::sync::Mutex<Option<crate::PreparingPlaybackAdoption>>,
    completed_track_identity: Option<crate::preparing_handoff::CompletedTrackIdentity>,
    pub project_path: PathBuf,
    pub recordings: Arc<ProjectRecordingsMeta>,
    pub renderer: Arc<editor::RendererHandle>,
    pub render_constants: Arc<RenderVideoConstants>,
    playback_active: watch::Sender<bool>,
    playback_active_rx: watch::Receiver<bool>,
    // Guards playback_active against a restart race: the event pump of a
    // replaced playback receives its Stop after the successor already sent
    // true, and without the epoch check that late Stop would flip the watch
    // to false while the new playback is running.
    playback_epoch: AtomicU64,
    pub state: Arc<Mutex<EditorState>>,
    on_state_change: Box<dyn Fn(&EditorState) + Send + Sync + 'static>,
    pub preview_tx: watch::Sender<Option<PreviewFrameInstruction>>,
    pub project_config: (
        watch::Sender<ProjectConfiguration>,
        watch::Receiver<ProjectConfiguration>,
    ),
    pub segment_medias: Arc<Vec<SegmentMedia>>,
    music_cache: Arc<std::sync::Mutex<crate::MusicTracks>>,
    meta: RecordingMeta,
    pub export_preview_active: Arc<AtomicBool>,
    pub export_active: AtomicBool,
    pub preview_layers: std::sync::Mutex<Option<RendererLayers>>,
    runtime_handle: tokio::runtime::Handle,
    audio_output: Arc<crate::AudioOutput>,
    preview_speed: crate::PreviewSpeedHandle,
    background_cancel: Arc<AtomicBool>,
    audio_prewarm_cancel: Arc<AtomicBool>,
    hover_analysis_started: AtomicBool,
    preview_activity_ms: Arc<AtomicU64>,
}

/// Background hover analysis waits this long after the last preview request,
/// so it never competes with scrubbing, dragging or settings changes.
const HOVER_ANALYSIS_IDLE_MS: u64 = 1000;

/// Hover anchors can be chosen on the base cursor or on any cursor style.
fn wants_hover_analysis(project: &ProjectConfiguration) -> bool {
    let wants = |cursor: &cap_project::CursorConfiguration| {
        cap_rendering::CursorAnchors::from_config(cursor).hover
    };
    wants(&project.cursor)
        || project.timeline.as_ref().is_some_and(|timeline| {
            timeline
                .style_segments
                .iter()
                .filter(|style| style.is_active_at(style.start))
                .filter_map(|style| style.overrides.cursor.as_ref())
                .any(wants)
        })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

impl EditorInstance {
    pub async fn new(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
    ) -> Result<Arc<Self>, String> {
        Self::new_with_audio_output(
            project_path,
            on_state_change,
            frame_cb,
            shared_device,
            Arc::new(crate::AudioOutput::new()),
        )
        .await
    }

    pub async fn new_with_frame_format(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
        frame_format: editor::EditorFrameFormat,
    ) -> Result<Arc<Self>, String> {
        Self::new_with_audio_output_and_frame_format(
            project_path,
            on_state_change,
            frame_cb,
            shared_device,
            frame_format,
            Arc::new(crate::AudioOutput::new()),
        )
        .await
    }

    /// Like [`EditorInstance::new`] but with a caller-provided audio output,
    /// letting harnesses substitute a headless sink while everything else
    /// (decoders, renderer, playback) runs the production path.
    pub async fn new_with_audio_output(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
        audio_output: Arc<crate::AudioOutput>,
    ) -> Result<Arc<Self>, String> {
        Self::new_with_audio_output_and_frame_format(
            project_path,
            on_state_change,
            frame_cb,
            shared_device,
            editor::EditorFrameFormat::Rgba,
            audio_output,
        )
        .await
    }

    pub async fn new_with_audio_output_and_frame_format(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
        frame_format: editor::EditorFrameFormat,
        audio_output: Arc<crate::AudioOutput>,
    ) -> Result<Arc<Self>, String> {
        Self::new_inner(
            project_path,
            on_state_change,
            frame_cb,
            shared_device,
            frame_format,
            audio_output,
            EditorStartupInputs::default(),
        )
        .await
    }

    pub async fn new_with_preloaded_recordings(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
        frame_format: editor::EditorFrameFormat,
        audio_output: Arc<crate::AudioOutput>,
        recordings: Arc<ProjectRecordingsMeta>,
    ) -> Result<Arc<Self>, String> {
        Self::new_inner(
            project_path,
            on_state_change,
            frame_cb,
            shared_device,
            frame_format,
            audio_output,
            EditorStartupInputs {
                recordings: Some(recordings),
                completed_audio: None,
            },
        )
        .await
    }

    pub async fn new_with_startup_inputs(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
        frame_format: editor::EditorFrameFormat,
        audio_output: Arc<crate::AudioOutput>,
        inputs: EditorStartupInputs,
    ) -> Result<Arc<Self>, String> {
        Self::new_inner(
            project_path,
            on_state_change,
            frame_cb,
            shared_device,
            frame_format,
            audio_output,
            inputs,
        )
        .await
    }

    async fn new_inner(
        project_path: PathBuf,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        shared_device: Option<SharedWgpuDevice>,
        frame_format: editor::EditorFrameFormat,
        audio_output: Arc<crate::AudioOutput>,
        inputs: EditorStartupInputs,
    ) -> Result<Arc<Self>, String> {
        let EditorStartupInputs {
            recordings: preloaded_recordings,
            completed_audio,
        } = inputs;
        if !project_path.exists() {
            return Err(format!("Video path {} not found!", project_path.display()));
        }

        let recording_meta = cap_project::RecordingMeta::load_for_project(&project_path)
            .map_err(|e| format!("Failed to load recording meta: {e}"))?;

        let RecordingMetaInner::Studio(meta) = &recording_meta.inner else {
            return Err("Cannot edit non-studio recordings".to_string());
        };

        meta.ensure_ordinary_media_access(&project_path)?;

        let segment_count = match meta.as_ref() {
            StudioRecordingMeta::SingleSegment { .. } => 1,
            StudioRecordingMeta::MultipleSegments { inner } => inner.segments.len(),
        };

        if segment_count == 0 {
            return Err(
                "Recording has no segments. It may need to be recovered first.".to_string(),
            );
        }

        let mut project = recording_meta.project_config();

        if project.timeline.is_none() {
            warn!("Project config has no timeline, creating one from recording segments");
            let timeline_segments = match meta.as_ref() {
                StudioRecordingMeta::SingleSegment { segment } => {
                    let display_path = recording_meta.path(&segment.display.path);
                    match display_video_duration(&display_path) {
                        Some(duration) if duration > 0.0 => vec![TimelineSegment {
                            recording_clip: 0,
                            start: 0.0,
                            end: duration,
                            timescale: 1.0,
                            name: None,
                            speed_audio_mode: None,
                            hide_cursor: None,
                            voice_eq: None,
                            volume: None,
                        }],
                        _ => {
                            warn!(
                                "Failed to determine display duration for {}, leaving timeline unset",
                                display_path.display()
                            );
                            Vec::new()
                        }
                    }
                }
                StudioRecordingMeta::MultipleSegments { inner } => inner
                    .segments
                    .iter()
                    .enumerate()
                    .filter_map(|(i, segment)| {
                        let display_path = recording_meta.path(&segment.display.path);
                        tracing::debug!(
                            "Attempting to get duration for segment {}: {:?}",
                            i,
                            display_path
                        );
                        let duration = display_video_duration(&display_path)?;
                        tracing::debug!("Final duration for segment {}: {}", i, duration);
                        if duration <= 0.0 {
                            return None;
                        }
                        Some(TimelineSegment {
                            recording_clip: i as u32,
                            start: 0.0,
                            end: duration,
                            timescale: 1.0,
                            name: None,
                            speed_audio_mode: None,
                            hide_cursor: None,
                            voice_eq: None,
                            volume: None,
                        })
                    })
                    .collect(),
            };

            if !timeline_segments.is_empty() {
                project.timeline = Some(TimelineConfiguration {
                    segments: timeline_segments,
                    transitions: Vec::new(),
                    zoom_segments: Vec::new(),
                    scene_segments: Vec::new(),
                    style_segments: Vec::new(),
                    image_segments: Vec::new(),
                    shape_segments: Vec::new(),
                    mask_segments: Vec::new(),
                    text_segments: Vec::new(),
                    caption_segments: Vec::new(),
                    keyboard_segments: Vec::new(),
                    audio_segments: Vec::new(),
                    camera3d_segments: Vec::new(),
                });

                if let Err(e) = project.write(&recording_meta.project_path) {
                    warn!("Failed to save auto-generated timeline: {}", e);
                }
            }
        }

        // Before any offsets are filled in below: those are already on the
        // current segment clock.
        let migrated = cap_project::migrate_late_audio_alignment(&mut project, meta, || {
            match &preloaded_recordings {
                Some(recordings) => recordings
                    .segments
                    .iter()
                    .map(|segment| segment.display.duration)
                    .collect(),
                None => display_durations(&recording_meta, meta),
            }
        });

        if project.clips.is_empty() {
            project.clips = initial_clip_configuration(&recording_meta.project_path, meta);

            if let Err(e) = project.write(&recording_meta.project_path) {
                warn!("Failed to save auto-generated clip offsets: {}", e);
            }
        } else if migrated && let Err(e) = project.write(&recording_meta.project_path) {
            warn!("Failed to save late audio alignment: {}", e);
        }

        // Segment setup (decoder init + audio handoff setup) is independent
        // of the GPU/render setup below, so run it concurrently on
        // its own task.
        // The env override lets headless harnesses on runners whose
        // VideoToolbox is too slow for real-time playback fall back to the
        // FFmpeg decoder.
        let force_ffmpeg_for_editor = cfg!(target_os = "windows")
            || std::env::var_os("CAP_EDITOR_FORCE_FFMPEG_DECODER").is_some();
        if force_ffmpeg_for_editor {
            tracing::info!("Using FFmpeg decoder for editor preview");
        }

        let completed_audio = completed_audio.and_then(|handoff| {
            let matching = handoff.into_matching(&recording_meta, meta);
            if matching.is_none() {
                tracing::debug!("Completed preparing audio did not match finalized metadata; decoding ordinary sources");
            }
            matching
        });
        let completed_track_identity = completed_audio
            .as_deref()
            .map(crate::preparing_handoff::completed_track_identity);
        let audio_prewarm_cancel = Arc::new(AtomicBool::new(false));
        let mut audio_prewarm_startup_guard =
            AtomicCancelGuard(Some(Arc::clone(&audio_prewarm_cancel)));
        let (project_tx, mut project_rx) = watch::channel(project.clone());
        let audio_prewarm = Arc::new(RecordingAudioPrewarm::new(Arc::clone(
            &audio_prewarm_cancel,
        )));
        let segments_task = tokio_util::task::AbortOnDropHandle::new(tokio::spawn({
            let recording_meta = recording_meta.clone();
            let studio_meta = (**meta).clone();
            let project = project.clone();
            let project_rx = project_rx.clone();
            let cancel = Arc::clone(&audio_prewarm_cancel);
            let prewarm = Arc::clone(&audio_prewarm);
            async move {
                let segments = create_segments_with_audio(
                    &recording_meta,
                    &studio_meta,
                    force_ffmpeg_for_editor,
                    true,
                    SegmentAudioDecode::Deferred,
                    completed_audio,
                    SegmentPlaybackAudioSetup {
                        project: Some(&project),
                        prewarm: Some(prewarm.as_ref()),
                    },
                )
                .await?;
                let segments = Arc::new(segments);
                supervise_playback_audio_prewarm(
                    &project,
                    project_rx,
                    Arc::clone(&segments),
                    cancel,
                    prewarm.take_decodes(),
                );
                Ok::<Arc<Vec<SegmentMedia>>, String>(segments)
            }
        }));

        // Open the session's audio output stream now (in the background) so
        // the first play press doesn't wait on the device — Bluetooth outputs
        // in particular can take seconds to wake.
        let has_declared_audio = match meta.as_ref() {
            StudioRecordingMeta::SingleSegment { segment } => segment.audio.is_some(),
            StudioRecordingMeta::MultipleSegments { inner } => inner
                .segments
                .iter()
                .any(|s| s.mic.is_some() || s.system_audio.is_some()),
        };
        let has_music = project
            .timeline
            .as_ref()
            .map(|t| !t.audio_segments.is_empty())
            .unwrap_or(false);
        if has_declared_audio || has_music {
            audio_output.prewarm();
        }

        let music_cache = Arc::new(std::sync::Mutex::new(crate::MusicTracks::new()));
        if has_music {
            let project = project.clone();
            let project_path = project_path.clone();
            let cache = Arc::clone(&music_cache);
            tokio::task::spawn_blocking(move || {
                let mut cache = cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                drop(crate::load_music_tracks(
                    &project,
                    &project_path,
                    &mut cache,
                ));
            });
        }

        let recordings = match preloaded_recordings {
            Some(recordings) => recordings,
            None => Arc::new(ProjectRecordingsMeta::new(
                &recording_meta.project_path,
                meta.as_ref(),
            )?),
        };

        cap_project::clamp_timeline_to_sources(
            &mut project,
            &cap_project::late_audio_trim_limits(
                meta,
                &recordings
                    .segments
                    .iter()
                    .map(|segment| segment.display.duration)
                    .collect::<Vec<_>>(),
            ),
        );
        if let (Some(original), Some(clamped)) = (&project_rx.borrow().timeline, &project.timeline)
            && original
                .segments
                .iter()
                .zip(&clamped.segments)
                .any(|(a, b)| a.end != b.end)
        {
            audio_prewarm_cancel.store(true, Ordering::Release);
        }
        cap_project::synchronize_legacy_keyboard(&recording_meta, &mut project);
        cap_project::synchronize_captions(
            &mut project,
            &recordings
                .segments
                .iter()
                .map(|segment| segment.display.duration)
                .collect::<Vec<_>>(),
        );
        project_tx.send_replace(project.clone());
        project_rx.borrow_and_update();

        let render_constants = if let Some(shared) = shared_device {
            let rc = RenderVideoConstants::new_with_device(
                shared,
                &recordings.segments,
                recording_meta.clone(),
                (**meta).clone(),
            )
            .map_err(|e| format!("Failed to create render constants: {e}"))?;
            Arc::new(rc)
        } else {
            let rc = RenderVideoConstants::new(
                &recordings.segments,
                recording_meta.clone(),
                (**meta).clone(),
            )
            .await
            .map_err(|e| format!("Failed to create render constants: {e}"))?;
            Arc::new(rc)
        };

        let layers_rx = editor::start_renderer_layers_creation(&render_constants, &project);

        let segments = segments_task
            .await
            .map_err(|e| format!("Segment setup task failed: {e}"))??;
        let (render_constants, layers_rx) =
            editor::finish_editor_layers(render_constants, layers_rx, &project).await?;

        let renderer = Arc::new(editor::Renderer::spawn_with_format(
            render_constants.clone(),
            frame_cb,
            layers_rx,
            frame_format,
        )?);

        let (preview_tx, preview_rx) = watch::channel(None);
        let (playback_active_tx, playback_active_rx) = watch::channel(false);

        let this = Arc::new(Self {
            preparing_adoption: std::sync::Mutex::new(None),
            completed_track_identity,
            project_path,
            recordings,
            renderer,
            render_constants,
            state: Arc::new(Mutex::new(EditorState {
                playhead_position: 0,
                playback_task: None,
                preview_task: None,
            })),
            on_state_change: Box::new(on_state_change),
            preview_tx,
            project_config: (project_tx, project_rx),
            segment_medias: segments,
            music_cache,
            meta: recording_meta,
            playback_active: playback_active_tx,
            playback_active_rx,
            export_preview_active: Arc::new(AtomicBool::new(false)),
            export_active: AtomicBool::new(false),
            preview_layers: std::sync::Mutex::new(None),
            playback_epoch: AtomicU64::new(0),
            runtime_handle: tokio::runtime::Handle::current(),
            audio_output,
            preview_speed: crate::PreviewSpeedHandle::default(),
            background_cancel: Arc::new(AtomicBool::new(false)),
            audio_prewarm_cancel,
            hover_analysis_started: AtomicBool::new(false),
            preview_activity_ms: Arc::new(AtomicU64::new(0)),
        });

        this.state.lock().await.preview_task =
            Some(this.clone().spawn_preview_renderer(preview_rx));
        this.ensure_hover_analysis();
        audio_prewarm_startup_guard.disarm();

        Ok(this)
    }

    #[cfg(test)]
    pub(crate) fn hover_analysis_started(&self) -> bool {
        self.hover_analysis_started.load(Ordering::Acquire)
    }

    fn cancel_audio_prewarm(&self) {
        self.audio_prewarm_cancel.store(true, Ordering::Release);
    }

    fn ensure_hover_analysis(&self) {
        if !wants_hover_analysis(&self.project_config.1.borrow())
            || self.hover_analysis_started.swap(true, Ordering::AcqRel)
        {
            return;
        }
        let Some(studio) = self.meta.studio_meta() else {
            return;
        };
        let displays: Vec<(PathBuf, f64)> = match studio {
            StudioRecordingMeta::SingleSegment { segment } => {
                vec![(self.meta.path(&segment.display.path), 0.0)]
            }
            StudioRecordingMeta::MultipleSegments { inner } => inner
                .segments
                .iter()
                .map(|segment| {
                    // Rendering skips the display video forward to the
                    // latest track start and reads the cursor at that same
                    // later time, so a display frame's cursor time is its
                    // timestamp plus the display's own start.
                    let display_start = segment
                        .latest_start_time()
                        .and(segment.display.start_time)
                        .unwrap_or(0.0);
                    (
                        self.meta.path(&segment.display.path),
                        display_start * 1000.0,
                    )
                })
                .collect(),
        };
        let jobs: Vec<_> = displays
            .into_iter()
            .enumerate()
            .filter_map(|(index, (display, offset_ms))| {
                let segment = self.segment_medias.get(index)?;
                if !crate::hover_analysis::has_pointer_position(&segment.cursor)
                    || !crate::hover_analysis::needs_analysis(&display)
                {
                    return None;
                }
                Some((
                    index,
                    display,
                    offset_ms,
                    Arc::clone(&segment.cursor),
                    Arc::clone(&segment.hover_changes),
                ))
            })
            .collect();
        if jobs.is_empty() {
            return;
        }

        let cancel = Arc::clone(&self.background_cancel);
        let playback = self.playback_active_rx.clone();
        let export_preview = Arc::clone(&self.export_preview_active);
        let preview_activity = Arc::clone(&self.preview_activity_ms);
        let project = self.project_config.1.clone();
        let should_pause = move || {
            cap_rendering::ExportActivity::any_running()
                || *playback.borrow()
                || export_preview.load(Ordering::Acquire)
                || now_ms().saturating_sub(preview_activity.load(Ordering::Acquire))
                    < HOVER_ANALYSIS_IDLE_MS
                || !wants_hover_analysis(&project.borrow())
        };
        let spawned = std::thread::Builder::new()
            .name("cursor-hover-analysis".into())
            .spawn(move || {
                crate::hover_analysis::lower_thread_priority();
                for (index, display, offset_ms, cursor, hover_changes) in jobs {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let started = std::time::Instant::now();
                    let mut reported = 0;
                    let mut progress = |fraction: f32| {
                        let quarter = (fraction * 4.0) as i32;
                        if quarter > reported {
                            reported = quarter;
                            tracing::debug!(segment = index, progress = fraction, "hover analysis");
                        }
                    };
                    match crate::hover_analysis::analyze(
                        &display,
                        &cursor,
                        offset_ms,
                        &cancel,
                        &should_pause,
                        &mut progress,
                    ) {
                        Ok(Some(changes)) => {
                            tracing::info!(
                                segment = index,
                                changes = changes.len(),
                                elapsed_ms = started.elapsed().as_millis() as u64,
                                "hover analysis finished"
                            );
                            if !changes.is_empty() {
                                hover_changes.replace(changes);
                            }
                        }
                        Ok(None) => return,
                        Err(error) => {
                            tracing::warn!(segment = index, %error, "hover analysis failed");
                        }
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start hover analysis");
        }
    }

    pub async fn install_preparing_handoff(
        &self,
        handoff: &crate::PreparingPlaybackHandoff,
    ) -> Result<(), String> {
        if self.preparing_adoption().is_some() {
            return Err("Editor already has a preparing candidate".into());
        }
        let admission = if self
            .completed_track_identity
            .as_ref()
            .is_some_and(|identity| handoff.matches_completed_audio(identity, &self.audio_output))
        {
            handoff.prepare_when_settled().await
        } else {
            Err("Preparing audio does not match this editor's completed sources or output".into())
        };
        let adoption = match admission {
            Ok(adoption) => adoption,
            Err(error) => {
                let exit = handoff.stop_and_wait().await;
                self.dispose().await;
                return Err(if exit.cleanup_failed {
                    format!("{error}; preparing audio ownership could not be released")
                } else {
                    error
                });
            }
        };
        *self
            .preparing_adoption
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(adoption);
        Ok(())
    }

    pub fn preparing_adoption(&self) -> Option<crate::PreparingPlaybackAdoption> {
        self.preparing_adoption
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn commit_preparing_frame(&self, frame: u32, fps: u32) -> bool {
        self.preparing_adoption()
            .is_some_and(|adoption| adoption.try_commit(frame, fps))
    }

    pub async fn start_preparing_handoff(
        self: &Arc<Self>,
        fps: u32,
        resolution: XY<u32>,
    ) -> Result<bool, PlaybackStartError> {
        let Some(adoption) = self.preparing_adoption() else {
            return Ok(false);
        };
        let Some(snapshot) = adoption.snapshot() else {
            return Ok(false);
        };
        if !snapshot.playback.playing {
            return Ok(false);
        }
        let frame = crate::preparing_handoff::presentation_frame(&snapshot, fps);
        self.start_playback_internal(fps, resolution, Some(frame), Some(adoption), true)
            .await?;
        Ok(true)
    }

    pub async fn recreate_preparing_candidate(
        self: &Arc<Self>,
        on_state_change: impl Fn(&EditorState) + Send + Sync + 'static,
        frame_cb: editor::EditorFrameCallback,
        frame_format: editor::EditorFrameFormat,
    ) -> Result<Arc<Self>, String> {
        let adoption = self
            .preparing_adoption()
            .ok_or("Editor has no preparing candidate")?;
        if !adoption.invalidated() {
            return Err("Preparing candidate is still current".into());
        }
        self.dispose().await;
        let adoption = adoption.retry().await?;
        let project = self.project_config.1.borrow().clone();
        let layers = editor::start_renderer_layers_creation(&self.render_constants, &project);
        let (render_constants, layers) =
            editor::finish_editor_layers(self.render_constants.clone(), layers, &project).await?;
        let renderer = Arc::new(editor::Renderer::spawn_with_format(
            render_constants.clone(),
            frame_cb,
            layers,
            frame_format,
        )?);
        let (preview_tx, preview_rx) = watch::channel(None);
        let (playback_active, playback_active_rx) = watch::channel(false);
        let next = Arc::new(Self {
            preparing_adoption: std::sync::Mutex::new(Some(adoption)),
            completed_track_identity: self.completed_track_identity.clone(),
            project_path: self.project_path.clone(),
            recordings: self.recordings.clone(),
            renderer,
            render_constants,
            playback_active,
            playback_active_rx,
            playback_epoch: AtomicU64::new(0),
            state: Arc::new(Mutex::new(EditorState {
                playhead_position: 0,
                playback_task: None,
                preview_task: None,
            })),
            on_state_change: Box::new(on_state_change),
            preview_tx,
            project_config: self.project_config.clone(),
            segment_medias: self.segment_medias.clone(),
            music_cache: self.music_cache.clone(),
            meta: self.meta.clone(),
            export_preview_active: Arc::new(AtomicBool::new(false)),
            export_active: AtomicBool::new(false),
            preview_layers: std::sync::Mutex::new(None),
            runtime_handle: self.runtime_handle.clone(),
            audio_output: self.audio_output.clone(),
            preview_speed: self.preview_speed.clone(),
            background_cancel: Arc::new(AtomicBool::new(false)),
            audio_prewarm_cancel: Arc::new(AtomicBool::new(false)),
            hover_analysis_started: AtomicBool::new(false),
            preview_activity_ms: Arc::new(AtomicU64::new(0)),
        });
        next.state.lock().await.preview_task =
            Some(next.clone().spawn_preview_renderer(preview_rx));
        next.ensure_hover_analysis();
        predecode_playback_audio(
            next.project_config.1.clone(),
            Arc::clone(&next.segment_medias),
            Arc::clone(&next.audio_prewarm_cancel),
        );
        Ok(next)
    }

    pub fn meta(&self) -> &RecordingMeta {
        &self.meta
    }

    pub fn background_cancel(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.background_cancel)
    }

    pub async fn dispose(&self) {
        self.dispose_inner(false).await;
    }

    pub async fn dispose_with_thumbnail(&self) -> bool {
        self.dispose_inner(true).await
    }

    async fn dispose_inner(&self, refresh_thumbnail: bool) -> bool {
        self.background_cancel.store(true, Ordering::Relaxed);
        self.cancel_audio_prewarm();
        self.playback_epoch.fetch_add(1, Ordering::SeqCst);
        self.playback_active.send_replace(false);
        let mut state = self.state.lock().await;

        if let Some(handle) = state.playback_task.take() {
            handle.stop();
        }

        if let Some(task) = state.preview_task.take() {
            task.abort();
            if let Err(e) = task.await {
                if e.is_cancelled() {
                    tracing::debug!("preview task cancelled during editor disposal");
                } else {
                    tracing::warn!("preview task abort await failed: {e}");
                }
            }
        }

        if !refresh_thumbnail {
            self.renderer.stop().await;
        }

        let adoption = self.preparing_adoption();
        let owns_output = adoption.as_ref().is_none_or(|adoption| adoption.is_owner());
        if let Some(adoption) = adoption {
            drop(adoption.stop_and_wait().await);
        }
        if owns_output {
            self.audio_output.shutdown();
        }

        let thumbnail_updated = if refresh_thumbnail {
            match self.refresh_thumbnail().await {
                Ok(updated) => updated,
                Err(error) => {
                    warn!(%error, path = %self.project_path.display(), "Recording thumbnail refresh failed");
                    false
                }
            }
        } else {
            false
        };
        if refresh_thumbnail {
            self.renderer.stop().await;
        }

        tokio::task::yield_now().await;

        drop(state);
        thumbnail_updated
    }

    pub async fn modify_and_emit_state(&self, modify: impl Fn(&mut EditorState)) {
        let mut state = self.state.lock().await;
        modify(&mut state);
        (self.on_state_change)(&state);
    }

    /// Decodes (and caches) the music tracks referenced by the current project
    /// config off the async runtime so playback start isn't blocked by ffmpeg.
    async fn load_music_tracks(&self) -> crate::MusicTracks {
        let project = self.project_config.1.borrow().clone();
        self.load_music_tracks_for(project).await
    }

    /// [`Self::load_music_tracks`] for an explicit config. The timeline's
    /// imported-audio waveforms read their samples through this so they share
    /// playback's decode cache instead of decoding the files a second time.
    pub async fn load_music_tracks_for(&self, project: ProjectConfiguration) -> crate::MusicTracks {
        let project_path = self.project_path.clone();
        let cache = self.music_cache.clone();

        tokio::task::spawn_blocking(move || {
            let mut cache = cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            crate::load_music_tracks(&project, &project_path, &mut cache)
        })
        .await
        .unwrap_or_default()
    }

    pub async fn start_playback(self: &Arc<Self>, fps: u32, resolution_base: XY<u32>) {
        if let Err(error) = self
            .start_playback_with_handle(fps, resolution_base, None)
            .await
        {
            warn!(fps, ?error, "Skipping playback start");
        }
    }

    pub async fn start_playback_with_handle(
        self: &Arc<Self>,
        fps: u32,
        resolution_base: XY<u32>,
        start_frame_number: Option<u32>,
    ) -> Result<PlaybackHandle, PlaybackStartError> {
        self.start_playback_with_audio(fps, resolution_base, start_frame_number, true)
            .await
    }

    pub async fn start_playback_with_audio(
        self: &Arc<Self>,
        fps: u32,
        resolution_base: XY<u32>,
        start_frame_number: Option<u32>,
        audio_enabled: bool,
    ) -> Result<PlaybackHandle, PlaybackStartError> {
        let adoption = self.preparing_adoption();
        if let Some(adoption) = adoption {
            if !adoption.is_owner() {
                return Err(PlaybackStartError::PreparingCandidate);
            }
            if adoption
                .stop_and_wait()
                .await
                .is_some_and(|exit| exit.cleanup_failed)
            {
                return Err(PlaybackStartError::PreparingCleanup);
            }
            drop(
                self.preparing_adoption
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take(),
            );
        }
        self.start_playback_internal(
            fps,
            resolution_base,
            start_frame_number,
            None,
            audio_enabled,
        )
        .await
    }

    async fn start_playback_internal(
        self: &Arc<Self>,
        fps: u32,
        resolution_base: XY<u32>,
        start_frame_number: Option<u32>,
        adoption: Option<crate::PreparingPlaybackAdoption>,
        audio_enabled: bool,
    ) -> Result<PlaybackHandle, PlaybackStartError> {
        let music = if audio_enabled {
            self.load_music_tracks().await
        } else {
            crate::MusicTracks::default()
        };

        if fps == 0 {
            return Err(PlaybackStartError::InvalidFps);
        }
        let (mut handle, epoch) = {
            let mut state = self.state.lock().await;

            if let Some(frame_number) = start_frame_number {
                state.playhead_position = frame_number;
            }
            let start_frame_number = start_frame_number.unwrap_or(state.playhead_position);

            let playback = playback::Playback {
                segment_medias: self.segment_medias.clone(),
                music: music.clone(),
                renderer: self.renderer.clone(),
                render_constants: self.render_constants.clone(),
                start_frame_number,
                project: self.project_config.0.subscribe(),
                audio_output: self.audio_output.clone(),
                telemetry: None,
                preview_speed: self.preview_speed.clone(),
            };
            let resource = adoption
                .is_none()
                .then(|| cap_utils::operation_diagnostics::resource_id(&self.project_path));
            let epoch = self.playback_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(previous) = state.playback_task.take() {
                previous.stop();
            }
            let playback_handle = playback
                .start_inner(
                    fps,
                    resolution_base,
                    resource,
                    adoption,
                    audio_enabled,
                    Arc::downgrade(self),
                )
                .await?;

            if !publish_playback_start(&self.playback_active, &self.background_cancel) {
                playback_handle.stop();
                return Err(PlaybackStartError::Disposed);
            }

            state.playback_task = Some(playback_handle.clone());

            (playback_handle, epoch)
        };

        let owned_handle = handle.clone();
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let event = *handle.receive_event().await;
                if this.playback_epoch.load(Ordering::SeqCst) == epoch
                    && handle.preparing_audio_released()
                {
                    drop(
                        this.preparing_adoption
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take(),
                    );
                }

                match event {
                    playback::PlaybackEvent::Start => {}
                    playback::PlaybackEvent::Frame(frame_number) => {
                        if this.playback_epoch.load(Ordering::SeqCst) != epoch {
                            continue;
                        }
                        this.modify_and_emit_state(|state| {
                            state.playhead_position = frame_number;
                        })
                        .await;
                    }
                    playback::PlaybackEvent::Stop => {
                        if this.playback_epoch.load(Ordering::SeqCst) == epoch
                            && let Err(e) = this.playback_active.send(false)
                        {
                            tracing::warn!(%e, "failed to send playback_active=false");
                        }
                        return;
                    }
                }
            }
        });

        Ok(owned_handle)
    }

    /// Sets how fast the preview plays. A running playback picks it up on its
    /// next frame without restarting; export and the project never see it.
    pub fn set_preview_speed(&self, speed: crate::PreviewSpeed) {
        self.preview_speed.set(speed);
    }

    pub fn preview_speed(&self) -> crate::PreviewSpeed {
        self.preview_speed.get()
    }

    /// True while a playback engine is live. Epoch-guarded against restart
    /// races, so a false here means the engine genuinely stopped -- end of
    /// timeline, warmup abort, or error -- not a stop/start transition.
    pub fn playback_watch(&self) -> watch::Receiver<bool> {
        self.playback_active_rx.clone()
    }

    /// Live-seek the running playback. Returns false when no engine is
    /// running (or it died before the seek landed); the caller decides
    /// whether that means a plain playhead move or a restart.
    pub async fn seek_playback(&self, frame_number: u32) -> bool {
        let state = self.state.lock().await;
        state
            .playback_task
            .as_ref()
            .is_some_and(|handle| handle.seek(frame_number))
    }

    fn spawn_preview_renderer(
        self: Arc<Self>,
        mut preview_rx: watch::Receiver<PreviewRequest>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut prefetch_cancel_token: Option<CancellationToken> = None;
            let mut last_presented: Option<Instant> = None;
            let mut cursor_cache = PreviewCursorCache::default();
            let mut project_rx = self.project_config.1.clone();
            let mut project = Arc::new(project_rx.borrow_and_update().clone());
            let mut zoom_timelines = HashMap::<u32, ZoomTransformTimeline>::new();
            let mut outgoing_zoom_timelines = HashMap::<u32, ZoomTransformTimeline>::new();
            let has_source_video = self
                .segment_medias
                .iter()
                .any(|media| media.decoders.has_source_video());
            let mut playback_rx = self.playback_active_rx.clone();
            let mut still_due: Option<(tokio::time::Instant, PreviewFrameInstruction)> = None;
            let mut render_still = false;

            loop {
                let still_deadline = still_due.map(|(at, _)| at);
                tokio::select! {
                    changed = preview_rx.changed() => {
                        changed.unwrap();
                        self.preview_activity_ms.store(now_ms(), Ordering::Release);
                        self.ensure_hover_analysis();
                    }
                    _ = tokio::time::sleep_until(still_deadline.unwrap_or_else(tokio::time::Instant::now)),
                        if still_deadline.is_some() =>
                    {
                        let Some((_, request)) = still_due.take() else {
                            continue;
                        };
                        if *preview_rx.borrow() != Some(request) {
                            continue;
                        }
                        render_still = true;
                    }
                    changed = playback_rx.changed(), if has_source_video => {
                        if changed.is_err() {
                            break;
                        }
                        let playing = *playback_rx.borrow_and_update();
                        still_due = None;
                        let request = *preview_rx.borrow();
                        if !playing && let Some((_, fps, resolution_base)) = request {
                            let frame = self.state.lock().await.playhead_position;
                            let request = (frame, fps, resolution_base);
                            self.preview_tx.send_if_modified(|value| {
                                *value = Some(request);
                                false
                            });
                            still_due =
                                Some((tokio::time::Instant::now() + PREVIEW_STILL_SETTLE, request));
                        }
                        continue;
                    }
                }
                still_due = None;

                loop {
                    let still_now = std::mem::take(&mut render_still);
                    let Some(request @ (frame_number, fps, resolution_base)) =
                        *preview_rx.borrow_and_update()
                    else {
                        break;
                    };

                    if let Some(token) = prefetch_cancel_token.take() {
                        token.cancel();
                    }

                    if *self.playback_active_rx.borrow() {
                        break;
                    }

                    if self.export_active.load(Ordering::Acquire) {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        break;
                    }

                    if let Some(previous) = refresh_project_snapshot(&mut project_rx, &mut project)
                        && !ZoomTransformTimeline::project_inputs_match(
                            &previous,
                            &project,
                            self.render_constants.options.screen_size,
                            self.render_constants.options.camera_size,
                        )
                    {
                        zoom_timelines.clear();
                        outgoing_zoom_timelines.clear();
                    }
                    let total_duration = project
                        .timeline
                        .as_ref()
                        .map(|timeline| timeline.duration())
                        .unwrap_or(0.0);
                    let total_frames = (total_duration * f64::from(fps)).ceil() as u32;
                    let mut last_frame = total_frames.saturating_sub(1);
                    if f64::from(last_frame) / f64::from(fps) >= total_duration {
                        last_frame = last_frame.saturating_sub(1);
                    }
                    let frame_number = frame_number.min(last_frame);
                    let frame_time = frame_number as f64 / fps as f64;
                    let transition_mapping = project.timeline.as_ref().and_then(|timeline| {
                        if timeline.transitions.is_empty() {
                            return None;
                        }
                        match timeline.get_frame_mapping(frame_time) {
                            Some(TimelineFrameMapping::Transition {
                                outgoing,
                                kind,
                                progress,
                                ..
                            }) => Some((outgoing, kind, progress)),
                            _ => None,
                        }
                    });

                    let Some((segment_time, clip_index)) =
                        cap_rendering::timeline_frame_source(&project, frame_time)
                    else {
                        warn!(
                            "Preview renderer: no segment found for frame {}",
                            frame_number
                        );
                        break;
                    };

                    let recording_clip = clip_index as u32;
                    let Some(segment_medias) = self.segment_medias.get(clip_index) else {
                        warn!(
                            recording_segment = recording_clip,
                            available = self.segment_medias.len(),
                            "Preview renderer: timeline uses a recording segment that does not exist"
                        );
                        break;
                    };
                    let sharpens = segment_time.is_some()
                        && segment_medias.decoders.has_source_video()
                        || transition_mapping.as_ref().is_some_and(|(outgoing, _, _)| {
                            self.segment_medias
                                .get(outgoing.segment.recording_clip as usize)
                                .is_some_and(|media| media.decoders.has_source_video())
                        });
                    if still_now && !sharpens {
                        break;
                    }
                    let clip_config = project.clips.iter().find(|v| v.index == recording_clip);
                    let clip_offsets = clip_config.map(|v| v.offsets).unwrap_or_default();
                    let tail_frame = || {
                        cap_rendering::DecodedSegmentFrames::timeline_tail(
                            self.render_constants.options.screen_size,
                        )
                    };

                    let new_cancel_token = CancellationToken::new();
                    prefetch_cancel_token = Some(new_cancel_token.clone());

                    tokio::select! {
                        biased;

                        _ = async {
                            if still_now {
                                still_interrupted(
                                    preview_rx.clone(),
                                    self.playback_active_rx.clone(),
                                )
                                .await;
                            } else {
                                preview_superseded_while_fresh(preview_rx.clone(), last_presented)
                                    .await;
                            }
                        } => {
                            continue;
                        }

                        segment_frames_opt = async {
                            let Some(segment_time) = segment_time else {
                                return Some(tail_frame());
                            };
                            if still_now {
                                segment_medias.decoders.get_frames_still(
                                    segment_time as f32,
                                    project.requires_camera(),
                                    true,
                                    clip_offsets,
                                ).await
                            } else {
                                segment_medias.decoders.get_frames_initial(
                                    segment_time as f32,
                                    project.requires_camera(),
                                    true,
                                    clip_offsets,
                                ).await
                            }
                        } => {
                            if preview_superseded(&preview_rx, last_presented)
                                || (still_now && preview_rx.has_changed().unwrap_or(false))
                            {
                                continue;
                            }
                            if still_now && *self.playback_active_rx.borrow() {
                                break;
                            }

                            if segment_frames_opt.is_none() {
                                warn!("Preview renderer: no frames returned for frame {}", frame_number);
                                break;
                            }

                            // Scrub renders sample the same precomputed spring
                            // timeline playback and export use (the old focus
                            // interpolator was never precomputed here and fell
                            // back to a divergent direct interpolation). The
                            // timeline is kept until its inputs change: it
                            // precomputes from t=0, so rebuilding it per frame
                            // made each scrub frame cost O(playhead).
                            let zoom_timeline = zoom_timelines
                                .entry(recording_clip)
                                .or_insert_with(|| {
                                    ZoomTransformTimeline::from_project_for_clip(
                                        &project,
                                        &segment_medias.cursor,
                                        total_duration,
                                        self.render_constants.options.screen_size,
                                        self.render_constants
                                            .options
                                            .camera_size
                                            .filter(|_| segment_medias.decoders.has_camera()),
                                        recording_clip,
                                    )
                                });
                            zoom_timeline
                                .ensure_precomputed_until((frame_number as f32 + 1.0) / fps as f32);

                            let outgoing_transition = if let Some((outgoing, kind, progress)) =
                                transition_mapping
                                && let Some(outgoing_media) = self
                                    .segment_medias
                                    .get(outgoing.segment.recording_clip as usize)
                            {
                                let outgoing_offsets = project
                                    .clips
                                    .iter()
                                    .find(|clip| clip.index == outgoing.segment.recording_clip)
                                    .map(|clip| clip.offsets)
                                    .unwrap_or_default();
                                let outgoing_frames = tokio::select! {
                                    biased;
                                    _ = async {
                                        if still_now {
                                            still_interrupted(
                                                preview_rx.clone(),
                                                self.playback_active_rx.clone(),
                                            )
                                            .await;
                                        } else {
                                            preview_superseded_while_fresh(
                                                preview_rx.clone(),
                                                last_presented,
                                            )
                                            .await;
                                        }
                                    } => {
                                        continue;
                                    }
                                    frames = async {
                                        let decoders = if outgoing.segment.recording_clip
                                            == recording_clip
                                        {
                                            outgoing_media.decoders.transition_side().await
                                        } else {
                                            &outgoing_media.decoders
                                        };
                                        if still_now {
                                            decoders
                                                .get_frames_still(
                                                    outgoing.source_time as f32,
                                                    project.requires_camera(),
                                                    true,
                                                    outgoing_offsets,
                                                )
                                                .await
                                        } else {
                                            decoders
                                                .get_frames_initial(
                                                    outgoing.source_time as f32,
                                                    project.requires_camera(),
                                                    true,
                                                    outgoing_offsets,
                                                )
                                                .await
                                        }
                                    } => frames,
                                };
                                if still_now
                                    && (preview_rx.has_changed().unwrap_or(false)
                                        || *self.playback_active_rx.borrow())
                                {
                                    continue;
                                }
                                if let Some(outgoing_frames) = outgoing_frames {
                                    let outgoing_zoom = outgoing_zoom_timelines
                                        .entry(outgoing.segment.recording_clip)
                                        .or_insert_with(|| {
                                            ZoomTransformTimeline::from_project_for_outgoing_clip(
                                                &project,
                                                &outgoing_media.cursor,
                                                total_duration,
                                                self.render_constants.options.screen_size,
                                                self.render_constants
                                                    .options
                                                    .camera_size
                                                    .filter(|_| outgoing_media.decoders.has_camera()),
                                                outgoing.segment.recording_clip,
                                            )
                                        });
                                    outgoing_zoom.ensure_precomputed_until(
                                        (frame_number as f32 + 1.0) / fps as f32,
                                    );
                                    let outgoing_cursor_timeline = cursor_cache.get_from(
                                        outgoing.segment.recording_clip,
                                        &outgoing_media.cursor,
                                        &outgoing_media.hover_changes,
                                        &project,
                                        Some(&outgoing_media.cursor_timelines),
                                    );
                                    if preview_superseded(&preview_rx, last_presented) {
                                        continue;
                                    }
                                    let outgoing_uniforms = if let Some(cursor_timeline) =
                                        &outgoing_cursor_timeline
                                    {
                                        ProjectUniforms::new_with_precomputed_cursor(
                                            &self.render_constants,
                                            &project,
                                            frame_number,
                                            fps,
                                            resolution_base,
                                            &outgoing_media.cursor,
                                            &outgoing_frames,
                                            total_duration,
                                            outgoing_zoom,
                                            cursor_timeline,
                                        )
                                    } else {
                                        ProjectUniforms::new_with_cursor_event_order(
                                            &self.render_constants,
                                            &project,
                                            frame_number,
                                            fps,
                                            resolution_base,
                                            &outgoing_media.cursor,
                                            &outgoing_frames,
                                            total_duration,
                                            outgoing_zoom,
                                            cursor_cache.event_order(&outgoing_media.cursor),
                                        )
                                    }
                                    .with_quality(RenderQuality::PausedPreview);
                                    Some((
                                        outgoing_frames,
                                        outgoing_uniforms,
                                        outgoing_media.cursor.clone(),
                                        kind,
                                        progress as f32,
                                    ))
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            if preview_superseded(&preview_rx, last_presented) {
                                continue;
                            }

                            let cursor_timeline = cursor_cache.get_from(
                                recording_clip,
                                &segment_medias.cursor,
                                &segment_medias.hover_changes,
                                &project,
                                Some(&segment_medias.cursor_timelines),
                            );
                            if preview_superseded(&preview_rx, last_presented) {
                                continue;
                            }

                            let mut next_segment_frames = segment_frames_opt;
                            let mut rendered = false;

                            for attempt in 0..PREVIEW_RENDER_MAX_ATTEMPTS {
                                let Some(segment_frames) = next_segment_frames.take() else {
                                    break;
                                };

                                let uniforms = if let Some(cursor_timeline) = &cursor_timeline {
                                    ProjectUniforms::new_with_precomputed_cursor(
                                        &self.render_constants,
                                        &project,
                                        frame_number,
                                        fps,
                                        resolution_base,
                                        &segment_medias.cursor,
                                        &segment_frames,
                                        total_duration,
                                        zoom_timeline,
                                        cursor_timeline,
                                    )
                                } else {
                                    ProjectUniforms::new_with_cursor_event_order(
                                        &self.render_constants,
                                        &project,
                                        frame_number,
                                        fps,
                                        resolution_base,
                                        &segment_medias.cursor,
                                        &segment_frames,
                                        total_duration,
                                        zoom_timeline,
                                        cursor_cache.event_order(&segment_medias.cursor),
                                    )
                                }
                                .with_quality(RenderQuality::PausedPreview);

                                if still_now {
                                    self.renderer.forget_last_frame().await;
                                }
                                let render_confirmed = if let Some((
                                    outgoing_frames,
                                    outgoing_uniforms,
                                    outgoing_cursor,
                                    kind,
                                    progress,
                                )) = &outgoing_transition
                                {
                                    self.renderer
                                        .render_transition_frame_confirmed(
                                            editor::RendererTransitionInput {
                                                segment_frames: outgoing_frames.clone(),
                                                uniforms: outgoing_uniforms.clone(),
                                                cursor: outgoing_cursor.clone(),
                                            },
                                            editor::RendererTransitionInput {
                                                segment_frames,
                                                uniforms,
                                                cursor: segment_medias.cursor.clone(),
                                            },
                                            *kind,
                                            *progress,
                                        )
                                        .await
                                } else {
                                    self.renderer
                                        .render_frame_confirmed(
                                            segment_frames,
                                            uniforms,
                                            segment_medias.cursor.clone(),
                                        )
                                        .await
                                };
                                if render_confirmed {
                                    rendered = true;
                                    last_presented = Some(Instant::now());
                                    break;
                                }

                                if preview_rx.has_changed().unwrap_or(false) {
                                    break;
                                }

                                if attempt + 1 < PREVIEW_RENDER_MAX_ATTEMPTS {
                                    tokio::time::sleep(std::time::Duration::from_millis(
                                        PREVIEW_RENDER_RETRY_DELAY_MS,
                                    ))
                                    .await;
                                    next_segment_frames = if let Some(segment_time) = segment_time {
                                        segment_medias
                                            .decoders
                                            .get_frames(
                                                segment_time as f32,
                                                project.requires_camera(),
                                                true,
                                                clip_offsets,
                                            )
                                            .await
                                    } else {
                                        Some(tail_frame())
                                    };
                                }
                            }

                            if rendered
                                && !still_now
                                && sharpens
                                && !*self.playback_active_rx.borrow()
                            {
                                still_due = Some((
                                    tokio::time::Instant::now() + PREVIEW_STILL_SETTLE,
                                    request,
                                ));
                            }

                            if !rendered && !preview_rx.has_changed().unwrap_or(false) {
                                warn!(
                                    frame_number,
                                    attempts = PREVIEW_RENDER_MAX_ATTEMPTS,
                                    "Preview renderer: frame render failed"
                                );
                            }

                            if rendered
                                && segment_time.is_some()
                                && !preview_rx.has_changed().unwrap_or(true)
                                && !*self.playback_active_rx.borrow()
                                && !self.export_preview_active.load(Ordering::Acquire)
                                && !self.export_active.load(Ordering::Acquire)
                            {
                                let this = self.clone();
                                let project = project.clone();
                                let cancel_token = new_cancel_token.clone();
                                let playback_rx = self.playback_active_rx.clone();
                                tokio::spawn(async move {
                                    for offset in 1..=15u32 {
                                        if cancel_token.is_cancelled()
                                            || *playback_rx.borrow()
                                            || this.export_preview_active.load(Ordering::Acquire)
                                            || this.export_active.load(Ordering::Acquire)
                                        {
                                            break;
                                        }

                                        let prefetch_frame =
                                            frame_number.saturating_add(offset);
                                        let Some((prefetch_segment_time, prefetch_segment)) =
                                            project.get_segment_time(
                                                prefetch_frame as f64 / fps as f64,
                                            )
                                        else {
                                            continue;
                                        };
                                        let Some(prefetch_segment_media) = this
                                            .segment_medias
                                            .get(prefetch_segment.recording_clip as usize)
                                        else {
                                            continue;
                                        };
                                        let prefetch_clip_offsets = project
                                            .clips
                                            .iter()
                                            .find(|v| {
                                                v.index == prefetch_segment.recording_clip
                                            })
                                            .map(|v| v.offsets)
                                            .unwrap_or_default();
                                        tokio::select! {
                                            biased;
                                            _ = cancel_token.cancelled() => break,
                                            _ = prefetch_segment_media.decoders.get_frames(
                                                prefetch_segment_time as f32,
                                                project.requires_camera(),
                                                true,
                                                prefetch_clip_offsets,
                                            ) => {}
                                        }

                                        if cancel_token.is_cancelled() {
                                            break;
                                        }
                                    }
                                });
                            }
                        }
                    }

                    break;
                }
            }
        })
    }

    fn get_studio_meta(&self) -> &StudioRecordingMeta {
        match &self.meta.inner {
            RecordingMetaInner::Studio(meta) => meta.as_ref(),
            _ => panic!("Not a studio recording"),
        }
    }

    pub fn get_total_frames(&self, fps: u32) -> u32 {
        let duration = get_duration(
            &self.recordings,
            &self.meta,
            self.get_studio_meta(),
            &self.project_config.1.borrow(),
        );

        (fps as f64 * duration).ceil() as u32
    }
}

impl Drop for EditorInstance {
    fn drop(&mut self) {
        self.background_cancel.store(true, Ordering::Relaxed);
        self.cancel_audio_prewarm();
        let renderer = self.renderer.clone();
        let state = self.state.clone();
        let handle = self.runtime_handle.clone();

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            handle.spawn(async move {
                let mut state = state.lock().await;
                if let Some(playback) = state.playback_task.take() {
                    playback.stop();
                }
                if let Some(task) = state.preview_task.take() {
                    task.abort();
                }
                drop(state);
                renderer.stop().await;
            });
        }));

        if result.is_err() {
            tracing::warn!("EditorInstance cleanup skipped — runtime is no longer available");
        }
    }
}

type PreviewFrameInstruction = (u32, u32, XY<u32>);

pub struct EditorState {
    pub playhead_position: u32,
    pub playback_task: Option<PlaybackHandle>,
    pub preview_task: Option<tokio::task::JoinHandle<()>>,
}

pub struct SegmentMedia {
    pub audio: AudioLoader,
    pub system_audio: AudioLoader,
    pub audio_timing_repair: SegmentAudioTimingRepair,
    pub cursor: Arc<CursorEvents>,
    pub hover_changes: Arc<HoverChanges>,
    /// `cursor` smoothed for the current cursor settings, built once and
    /// shared by the preview and playback.
    pub cursor_timelines: Arc<CursorTimelineMemo>,
    pub keyboard: Arc<cap_project::KeyboardEvents>,
    pub keyboard_offset_secs: f64,
    pub decoders: RecordingSegmentDecoders,
}

pub type AudioLoader = cap_audio::ProgressiveAudio;

#[derive(Default)]
pub struct EditorStartupInputs {
    pub recordings: Option<Arc<ProjectRecordingsMeta>>,
    pub completed_audio: Option<CompletedAudioHandoff>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SegmentAudioTimingRepair {
    pub mic_offset_secs: f32,
    pub system_audio_offset_secs: f32,
}

#[derive(Clone, Copy)]
enum LegacyAudioLogTrack {
    Mic,
    SystemAudio,
}

impl LegacyAudioLogTrack {
    fn span(self) -> &'static str {
        match self {
            Self::Mic => "mic-out",
            Self::SystemAudio => "system-audio-out",
        }
    }
}

struct LegacyAudioTimingRepair<'a> {
    log: Option<&'a str>,
}

impl LegacyAudioTimingRepair<'_> {
    fn offset(
        &self,
        segment_index: usize,
        track: LegacyAudioLogTrack,
        structured_summary: Option<&cap_project::AudioGapSummary>,
    ) -> f32 {
        let structured_offset = audio_timing_repair_offset(structured_summary);
        if structured_offset != 0.0 {
            return structured_offset;
        }

        let should_try_legacy = match structured_summary {
            Some(summary) => {
                summary.startup_overlap_trimmed_ms == 0 && summary.total_overlap_trimmed_ms > 0
            }
            None => true,
        };
        if !should_try_legacy {
            return 0.0;
        }

        self.summary(segment_index, track)
            .as_ref()
            .map(|summary| audio_timing_repair_offset(Some(summary)))
            .unwrap_or(0.0)
    }

    fn summary(
        &self,
        segment_index: usize,
        track: LegacyAudioLogTrack,
    ) -> Option<cap_project::AudioGapSummary> {
        legacy_audio_gap_summary_from_log(self.log?, segment_index, track)
    }
}

const MIN_STALE_STARTUP_DROPS: u32 = 3;
const MIN_STALE_STARTUP_TRIMMED_MS: u32 = 100;
const MAX_STALE_STARTUP_REPAIR_MS: u32 = 2_000;
const STARTUP_OVERLAP_DROP_FRAME_COUNT: u32 = 3;

fn parse_u32_log_field(line: &str, field: &str) -> Option<u32> {
    let value = line
        .split_once(field)?
        .1
        .split(|c: char| !c.is_ascii_digit())
        .next()?;
    value.parse().ok()
}

fn legacy_audio_gap_summary_from_log(
    log: &str,
    segment_index: usize,
    track: LegacyAudioLogTrack,
) -> Option<cap_project::AudioGapSummary> {
    let segment_marker = format!("segment{{index={segment_index}}}");
    let track_marker = format!(":{}:", track.span());
    let mut summary = cap_project::AudioGapSummary {
        total_overlap_trimmed_ms: 0,
        startup_overlap_trimmed_ms: 0,
        overlap_dropped_frames: 0,
        startup_overlap_drops: 0,
    };

    for line in log.lines() {
        if !line.contains(&segment_marker) || !line.contains(&track_marker) {
            continue;
        }

        let dropped = line.contains("Dropping overlapping audio frame");
        let trimmed = line.contains("Trimmed overlapping audio frame");
        if !(dropped || trimmed) {
            continue;
        }

        let Some(overlap_ms) = parse_u32_log_field(line, "overlap_ms=") else {
            continue;
        };
        let Some(frame_count) = parse_u32_log_field(line, "frame_count=") else {
            continue;
        };

        summary.total_overlap_trimmed_ms =
            summary.total_overlap_trimmed_ms.saturating_add(overlap_ms);

        if frame_count < STARTUP_OVERLAP_DROP_FRAME_COUNT {
            summary.startup_overlap_trimmed_ms = summary
                .startup_overlap_trimmed_ms
                .saturating_add(overlap_ms);
        }

        if dropped {
            summary.overlap_dropped_frames = summary.overlap_dropped_frames.saturating_add(1);
            if frame_count < STARTUP_OVERLAP_DROP_FRAME_COUNT {
                summary.startup_overlap_drops = summary.startup_overlap_drops.saturating_add(1);
            }
        }
    }

    (summary.total_overlap_trimmed_ms > 0).then_some(summary)
}

fn audio_timing_repair_offset(summary: Option<&cap_project::AudioGapSummary>) -> f32 {
    let Some(summary) = summary else {
        return 0.0;
    };

    if summary.startup_overlap_drops < MIN_STALE_STARTUP_DROPS
        || summary.overlap_dropped_frames < MIN_STALE_STARTUP_DROPS
        || !(MIN_STALE_STARTUP_TRIMMED_MS..=MAX_STALE_STARTUP_REPAIR_MS)
            .contains(&summary.startup_overlap_trimmed_ms)
    {
        return 0.0;
    }

    -(summary.startup_overlap_trimmed_ms as f32 / 1_000.0)
}

pub fn segment_audio_timing_repairs(
    meta: &StudioRecordingMeta,
    legacy_log: Option<&str>,
) -> Vec<SegmentAudioTimingRepair> {
    let count = match meta {
        StudioRecordingMeta::SingleSegment { .. } => 1,
        StudioRecordingMeta::MultipleSegments { inner } => inner.segments.len(),
    };
    (0..count)
        .map(|index| segment_audio_timing_repair(meta, index, legacy_log))
        .collect()
}

fn segment_audio_timing_repair(
    meta: &StudioRecordingMeta,
    index: usize,
    legacy_log: Option<&str>,
) -> SegmentAudioTimingRepair {
    let legacy = LegacyAudioTimingRepair { log: legacy_log };
    match meta {
        StudioRecordingMeta::SingleSegment { segment } => SegmentAudioTimingRepair {
            mic_offset_secs: legacy.offset(
                0,
                LegacyAudioLogTrack::Mic,
                segment
                    .audio
                    .as_ref()
                    .and_then(|audio| audio.gap_summary.as_ref()),
            ),
            system_audio_offset_secs: 0.0,
        },
        StudioRecordingMeta::MultipleSegments { inner } => {
            let segment = &inner.segments[index];
            SegmentAudioTimingRepair {
                mic_offset_secs: legacy.offset(
                    index,
                    LegacyAudioLogTrack::Mic,
                    segment
                        .mic
                        .as_ref()
                        .and_then(|audio| audio.gap_summary.as_ref()),
                ),
                system_audio_offset_secs: legacy.offset(
                    index,
                    LegacyAudioLogTrack::SystemAudio,
                    segment
                        .system_audio
                        .as_ref()
                        .and_then(|audio| audio.gap_summary.as_ref()),
                ),
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SegmentAudioDecode {
    Eager,
    Deferred,
}

struct RecordingAudioPrewarm {
    cancel: Arc<AtomicBool>,
    decodes: std::sync::Mutex<Vec<tokio::task::JoinHandle<Option<Arc<cap_audio::DecodedAudio>>>>>,
}

impl RecordingAudioPrewarm {
    fn new(cancel: Arc<AtomicBool>) -> Self {
        Self {
            cancel,
            decodes: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn start(&self, loader: &AudioLoader, ranges: &[(usize, usize)]) {
        if ranges.is_empty() || loader.source_path().is_none() {
            return;
        }
        let decode =
            predecode_audio_track(loader.clone(), ranges.to_vec(), Arc::clone(&self.cancel));
        self.decodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(decode);
    }

    fn take_decodes(&self) -> Vec<tokio::task::JoinHandle<Option<Arc<cap_audio::DecodedAudio>>>> {
        std::mem::take(
            &mut *self
                .decodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

fn publish_playback_start(active: &watch::Sender<bool>, disposed: &AtomicBool) -> bool {
    // Serialize the cancellation check with disposal's final inactive notification.
    active.send_if_modified(|playing| {
        if disposed.load(Ordering::Relaxed) {
            return false;
        }
        *playing = true;
        true
    })
}

type AudioPrewarmJob = (AudioLoader, Vec<(usize, usize)>);

fn spawn_audio_prewarm(
    mut project_rx: watch::Receiver<ProjectConfiguration>,
    decodes: Vec<tokio::task::JoinHandle<Option<Arc<cap_audio::DecodedAudio>>>>,
    initial_ranges: Vec<crate::segments::RecordingAudioRanges>,
    repairs: Vec<SegmentAudioTimingRepair>,
    segment_medias: Arc<Vec<SegmentMedia>>,
    cancel: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<()>> {
    let media = Arc::downgrade(&segment_medias);
    tokio::spawn(async move {
        let mut previous = initial_ranges;
        loop {
            // Setup can clamp the timeline before the video decoders finish opening.
            let next =
                crate::segments::recording_track_ranges(&project_rx.borrow_and_update(), &repairs);
            if previous != next {
                cancel.store(true, Ordering::Release);
                previous = next;
            }
            // A watch update can coalesce A -> B -> A while playback decodes B.
            let Some(segments) = media.upgrade() else {
                break;
            };
            for (segment, ranges) in segments.iter().zip(&previous) {
                segment.audio.retain_cached_ranges(&ranges.mic);
                segment
                    .system_audio
                    .retain_cached_ranges(&ranges.system_audio);
            }
            drop(segments);
            if project_rx.changed().await.is_err() {
                break;
            }
        }
    });
    if decodes.is_empty() {
        return None;
    }
    Some(tokio::spawn(async move {
        for decode in decodes {
            if let Err(error) = decode.await {
                tracing::debug!(%error, "Editor audio pre-decode worker failed");
            }
        }
        drop(segment_medias);
    }))
}

fn playback_audio_prewarm_plan(
    segment_medias: &[SegmentMedia],
    project: &ProjectConfiguration,
) -> (
    Vec<SegmentAudioTimingRepair>,
    Vec<crate::segments::RecordingAudioRanges>,
    Vec<AudioPrewarmJob>,
) {
    let repairs = segment_medias
        .iter()
        .map(|segment| segment.audio_timing_repair)
        .collect::<Vec<_>>();
    let ranges = crate::segments::recording_track_ranges(project, &repairs);
    let jobs = segment_medias
        .iter()
        .zip(&ranges)
        .flat_map(|(segment, ranges)| {
            [
                (segment.audio.clone(), ranges.mic.clone()),
                (segment.system_audio.clone(), ranges.system_audio.clone()),
            ]
        })
        .filter(|(_, ranges)| !ranges.is_empty())
        .collect::<Vec<_>>();
    (repairs, ranges, jobs)
}

fn supervise_playback_audio_prewarm(
    project: &ProjectConfiguration,
    project_rx: watch::Receiver<ProjectConfiguration>,
    segment_medias: Arc<Vec<SegmentMedia>>,
    cancel: Arc<AtomicBool>,
    decodes: Vec<tokio::task::JoinHandle<Option<Arc<cap_audio::DecodedAudio>>>>,
) {
    let (repairs, ranges, _) = playback_audio_prewarm_plan(&segment_medias, project);
    drop(spawn_audio_prewarm(
        project_rx,
        decodes,
        ranges,
        repairs,
        segment_medias,
        cancel,
    ));
}

fn predecode_playback_audio(
    project_rx: watch::Receiver<ProjectConfiguration>,
    segment_medias: Arc<Vec<SegmentMedia>>,
    cancel: Arc<AtomicBool>,
) {
    let project = project_rx.borrow().clone();
    let (_, _, jobs) = playback_audio_prewarm_plan(&segment_medias, &project);
    let prewarm = RecordingAudioPrewarm::new(Arc::clone(&cancel));
    for (loader, ranges) in jobs {
        prewarm.start(&loader, &ranges);
    }
    supervise_playback_audio_prewarm(
        &project,
        project_rx,
        segment_medias,
        cancel,
        prewarm.take_decodes(),
    );
}

fn predecode_audio_track(
    loader: AudioLoader,
    ranges: Vec<(usize, usize)>,
    cancel: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Option<Arc<cap_audio::DecodedAudio>>> {
    tokio::task::spawn_blocking(move || {
        let ranges = ranges
            .into_iter()
            .map(|(start, end)| start..end)
            .collect::<Vec<_>>();
        match loader.decode_ranges_with_cancel(&ranges, None, Some(cancel.as_ref())) {
            Ok(audio) => audio,
            Err(error) => {
                if !cancel.load(Ordering::Relaxed) {
                    tracing::debug!(%error, "Editor audio pre-decode failed");
                }
                None
            }
        }
    })
}

fn audio_loader(path: PathBuf, label: String, decode: SegmentAudioDecode) -> AudioLoader {
    match decode {
        SegmentAudioDecode::Eager => AudioLoader::spawn(path, label),
        SegmentAudioDecode::Deferred => AudioLoader::deferred(path, label),
    }
}

fn audio_loader_with_completed(
    path: PathBuf,
    label: String,
    completed: Option<Arc<cap_audio::DecodedAudio>>,
    ranges: Option<&[(usize, usize)]>,
    decode: SegmentAudioDecode,
) -> AudioLoader {
    if let (Some(audio), Some(ranges)) = (completed, ranges) {
        let ranges = ranges
            .iter()
            .map(|(start, end)| *start..*end)
            .collect::<Vec<_>>();
        match cap_audio::reuse_decoded_audio_for_ranges(audio, &ranges) {
            Ok(Some(audio)) => {
                return AudioLoader::deferred_with_decoded(path, label, audio, ranges);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, "Completed preparing audio could not be reused");
            }
        }
    }
    audio_loader(path, label, decode)
}

#[derive(Default)]
struct SegmentPlaybackAudioSetup<'a> {
    project: Option<&'a ProjectConfiguration>,
    prewarm: Option<&'a RecordingAudioPrewarm>,
}

pub async fn create_segments(
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    force_ffmpeg: bool,
) -> Result<Vec<SegmentMedia>, String> {
    create_segments_with_audio(
        recording_meta,
        meta,
        force_ffmpeg,
        true,
        SegmentAudioDecode::Eager,
        None,
        SegmentPlaybackAudioSetup::default(),
    )
    .await
}

pub async fn create_segments_without_audio(
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    force_ffmpeg: bool,
) -> Result<Vec<SegmentMedia>, String> {
    create_segments_with_audio(
        recording_meta,
        meta,
        force_ffmpeg,
        false,
        SegmentAudioDecode::Eager,
        None,
        SegmentPlaybackAudioSetup::default(),
    )
    .await
}

async fn create_segments_with_audio(
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    force_ffmpeg: bool,
    load_audio: bool,
    audio_decode: SegmentAudioDecode,
    completed_audio: Option<Vec<crate::completed_audio::CompletedAudioSegment>>,
    playback_audio: SegmentPlaybackAudioSetup<'_>,
) -> Result<Vec<SegmentMedia>, String> {
    let SegmentPlaybackAudioSetup {
        project,
        prewarm: audio_prewarm,
    } = playback_audio;
    let legacy_log =
        std::fs::read_to_string(recording_meta.project_path.join("recording-logs.log")).ok();
    let legacy_log = legacy_log.as_deref();
    let segment_count = match meta {
        cap_project::StudioRecordingMeta::SingleSegment { .. } => 1,
        cap_project::StudioRecordingMeta::MultipleSegments { inner, .. } => inner.segments.len(),
    };
    let repairs = (0..segment_count)
        .map(|index| segment_audio_timing_repair(meta, index, legacy_log))
        .collect::<Vec<_>>();
    let recording_ranges =
        project.map(|project| crate::segments::recording_track_ranges(project, &repairs));

    match &meta {
        cap_project::StudioRecordingMeta::SingleSegment { segment: s } => {
            let audio = s
                .audio
                .as_ref()
                .filter(|_| load_audio)
                .map(|audio_meta| {
                    let completed = completed_audio
                        .as_ref()
                        .and_then(|segments| segments.first())
                        .and_then(|segment| segment.mic.clone());
                    audio_loader_with_completed(
                        recording_meta.path(&audio_meta.path),
                        "SingleSegment Audio".to_string(),
                        completed,
                        recording_ranges
                            .as_ref()
                            .and_then(|ranges| ranges.first())
                            .map(|ranges| ranges.mic.as_slice()),
                        audio_decode,
                    )
                })
                .unwrap_or_else(AudioLoader::none);
            if let Some(prewarm) = audio_prewarm
                && let Some(ranges) = recording_ranges.as_ref().and_then(|ranges| ranges.first())
            {
                prewarm.start(&audio, &ranges.mic);
            }

            let cursor = Arc::new(
                s.cursor
                    .as_ref()
                    .map(|cursor_path| {
                        let full_path = recording_meta.path(cursor_path);
                        match CursorEvents::load_from_file(&full_path) {
                            Ok(events) => events,
                            Err(e) => {
                                warn!(
                                    "Failed to load cursor events from {}: {}",
                                    full_path.display(),
                                    e
                                );
                                CursorEvents::default()
                            }
                        }
                    })
                    .unwrap_or_default(),
            );

            let decoders = RecordingSegmentDecoders::new(
                recording_meta,
                meta,
                SegmentVideoPaths {
                    display: recording_meta.path(&s.display.path),
                    camera: s.camera.as_ref().map(|c| recording_meta.path(&c.path)),
                },
                0,
                force_ffmpeg,
            )
            .await
            .map_err(|e| format!("SingleSegment / {e}"))?;

            let hover_changes = Arc::new(HoverChanges::new(
                crate::hover_analysis::cached_changes(&recording_meta.path(&s.display.path))
                    .unwrap_or_default(),
            ));

            Ok(vec![SegmentMedia {
                audio,
                system_audio: AudioLoader::none(),
                audio_timing_repair: repairs[0],
                cursor,
                hover_changes,
                cursor_timelines: Arc::default(),
                keyboard: Arc::new(Default::default()),
                keyboard_offset_secs: 0.0,
                decoders,
            }])
        }
        cap_project::StudioRecordingMeta::MultipleSegments { inner, .. } => {
            // Segments initialize concurrently: decoder setup dominates and is
            // independent per segment, while audio stays undecoded until use.
            let segment_futures = inner.segments.iter().enumerate().map(|(i, s)| {
                let completed_segment = completed_audio
                    .as_ref()
                    .and_then(|segments| segments.get(i))
                    .cloned();
                let segment_ranges = recording_ranges
                    .as_ref()
                    .and_then(|ranges| ranges.get(i))
                    .cloned();
                let repair = repairs[i];
                async move {
                    let audio = s
                        .mic
                        .as_ref()
                        .filter(|_| load_audio)
                        .map(|audio| {
                            audio_loader_with_completed(
                                recording_meta.path(&audio.path),
                                format!("MultipleSegments {i} Audio"),
                                completed_segment
                                    .as_ref()
                                    .and_then(|segment| segment.mic.clone()),
                                segment_ranges.as_ref().map(|ranges| ranges.mic.as_slice()),
                                audio_decode,
                            )
                        })
                        .unwrap_or_else(AudioLoader::none);

                    let system_audio = s
                        .usable_system_audio()
                        .filter(|_| load_audio)
                        .map(|audio| {
                            audio_loader_with_completed(
                                recording_meta.path(&audio.path),
                                format!("MultipleSegments {i} System Audio"),
                                completed_segment
                                    .as_ref()
                                    .and_then(|segment| segment.system_audio.clone()),
                                segment_ranges
                                    .as_ref()
                                    .map(|ranges| ranges.system_audio.as_slice()),
                                audio_decode,
                            )
                        })
                        .unwrap_or_else(AudioLoader::none);
                    if let Some(prewarm) = audio_prewarm
                        && let Some(ranges) = segment_ranges.as_ref()
                    {
                        prewarm.start(&audio, &ranges.mic);
                        prewarm.start(&system_audio, &ranges.system_audio);
                    }

                    let cursor = Arc::new(s.cursor_events(recording_meta));

                    let decoders = RecordingSegmentDecoders::new(
                        recording_meta,
                        meta,
                        SegmentVideoPaths {
                            display: recording_meta.path(&s.display.path),
                            camera: s.camera.as_ref().map(|c| recording_meta.path(&c.path)),
                        },
                        i,
                        force_ffmpeg,
                    )
                    .await
                    .map_err(|e| format!("MultipleSegments {i} / {e}"))?;

                    let keyboard = Arc::new(s.keyboard_events(recording_meta));
                    let hover_changes = Arc::new(HoverChanges::new(
                        crate::hover_analysis::cached_changes(
                            &recording_meta.path(&s.display.path),
                        )
                        .unwrap_or_default(),
                    ));

                    Ok::<SegmentMedia, String>(SegmentMedia {
                        audio,
                        system_audio,
                        audio_timing_repair: repair,
                        cursor,
                        hover_changes,
                        cursor_timelines: Arc::default(),
                        keyboard,
                        keyboard_offset_secs: s.latest_start_time().unwrap_or(0.0),
                        decoders,
                    })
                }
            });

            futures::future::try_join_all(segment_futures).await
        }
    }
}

pub fn initial_clip_configuration(
    project_path: &std::path::Path,
    meta: &StudioRecordingMeta,
) -> Vec<cap_project::ClipConfiguration> {
    let calibration_store = load_calibration_store(project_path);
    match meta {
        StudioRecordingMeta::MultipleSegments { inner } => inner
            .segments
            .iter()
            .enumerate()
            .map(|(i, segment)| {
                let calibration_offset = get_calibration_offset(
                    segment.camera_device_id(),
                    segment.mic_device_id(),
                    &calibration_store,
                );
                cap_project::ClipConfiguration {
                    index: i as u32,
                    offsets: segment.calculate_audio_offsets_with_calibration(calibration_offset),
                    offsets_auto_calculated: true,
                }
            })
            .collect(),
        StudioRecordingMeta::SingleSegment { .. } => vec![cap_project::ClipConfiguration {
            index: 0,
            offsets: cap_project::ClipOffsets::default(),
            offsets_auto_calculated: false,
        }],
    }
}

/// Each clip's display duration, the source clock captions are timed on.
fn display_durations(recording_meta: &RecordingMeta, meta: &StudioRecordingMeta) -> Vec<f64> {
    match meta {
        StudioRecordingMeta::SingleSegment { segment } => {
            vec![display_video_duration(&recording_meta.path(&segment.display.path)).unwrap_or(0.0)]
        }
        StudioRecordingMeta::MultipleSegments { inner } => inner
            .segments
            .iter()
            .map(|segment| {
                display_video_duration(&recording_meta.path(&segment.display.path)).unwrap_or(0.0)
            })
            .collect(),
    }
}

fn load_calibration_store(project_path: &std::path::Path) -> cap_audio::CalibrationStore {
    let calibration_dir = project_path
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| project_path.to_path_buf());

    cap_audio::CalibrationStore::load(&calibration_dir)
}

fn get_calibration_offset(
    camera_id: Option<&str>,
    mic_id: Option<&str>,
    store: &cap_audio::CalibrationStore,
) -> Option<f32> {
    match (camera_id, mic_id) {
        (Some(cam), Some(mic)) => store.get_offset(cam, mic).map(|o| o as f32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposal_during_audio_decode_cannot_reactivate_playback() {
        let (active, status) = watch::channel(false);
        let disposed = AtomicBool::new(false);
        assert!(publish_playback_start(&active, &disposed));
        assert!(*status.borrow());
        disposed.store(true, Ordering::Relaxed);
        active.send_replace(false);
        assert!(!publish_playback_start(&active, &disposed));
        assert!(!*status.borrow());
    }

    #[test]
    fn changing_how_the_cursor_follows_rebuilds_its_timeline() {
        let mut cursor = cap_project::CursorConfiguration::default();
        let on_pointer = cursor_timeline_settings(&cursor);
        cursor.follow = cap_project::CursorFollow::Trailing;
        assert_ne!(cursor_timeline_settings(&cursor), on_pointer);
    }
    use cap_project::{AudioGapSummary, CursorClickEvent, CursorConfiguration, CursorMoveEvent};

    fn scrub_request(frame: u32) -> PreviewRequest {
        Some((frame, 60, XY::new(960, 540)))
    }

    fn overdue_frame() -> Option<Instant> {
        Instant::now().checked_sub(PREVIEW_SCRUB_FRAME_INTERVAL)
    }

    #[test]
    fn preview_frames_go_overdue_after_the_scrub_interval() {
        assert!(preview_frame_overdue(None));
        assert!(!preview_frame_overdue(Some(Instant::now())));
        assert!(preview_frame_overdue(overdue_frame()));
    }

    #[test]
    fn newer_requests_cancel_only_while_a_frame_is_fresh() {
        let (tx, rx) = watch::channel(scrub_request(0));
        assert!(!preview_superseded(&rx, Some(Instant::now())));

        tx.send_modify(|request| *request = scrub_request(10));
        assert!(preview_superseded(&rx, Some(Instant::now())));
        assert!(!preview_superseded(&rx, overdue_frame()));
        assert!(!preview_superseded(&rx, None));
    }

    #[tokio::test]
    async fn fresh_frames_yield_to_newer_requests_and_keep_them_queued() {
        let (tx, mut rx) = watch::channel(scrub_request(0));
        let superseded = preview_superseded_while_fresh(rx.clone(), Some(Instant::now()));
        tx.send_modify(|request| *request = scrub_request(10));

        tokio::time::timeout(Duration::from_secs(1), superseded)
            .await
            .expect("a newer request should cancel a frame while the last one is fresh");
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), scrub_request(10));
    }

    #[tokio::test]
    async fn overdue_frames_finish_before_newer_requests() {
        let (tx, mut rx) = watch::channel(scrub_request(0));
        let superseded = preview_superseded_while_fresh(rx.clone(), overdue_frame());
        tx.send_modify(|request| *request = scrub_request(10));

        assert!(
            tokio::time::timeout(Duration::from_millis(100), superseded)
                .await
                .is_err(),
            "an overdue frame should not be cancelled by a newer request"
        );
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), scrub_request(10));
    }

    #[tokio::test]
    async fn audio_loader_defers_decode_until_requested() {
        let loader = audio_loader(
            "not-created/audio.m4a".into(),
            "ordinary".into(),
            SegmentAudioDecode::Deferred,
        );
        assert!(!loader.is_started());
        assert!(loader.get().await.is_err());
        assert!(loader.is_started());
    }

    #[tokio::test]
    async fn export_audio_loader_starts_decoding_immediately() {
        let loader = audio_loader(
            "not-created/audio.m4a".into(),
            "export".into(),
            SegmentAudioDecode::Eager,
        );
        assert!(loader.is_started());
    }

    fn write_mono_wav(path: &Path, frames: usize) {
        let rate = cap_audio::AudioData::SAMPLE_RATE;
        let data_size = frames * 2;
        let mut bytes = Vec::with_capacity(44 + data_size);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data_size as u32).to_le_bytes());
        bytes.resize(44 + data_size, 0);
        std::fs::write(path, bytes).unwrap();
    }

    fn predecode_project(start: f64, end: f64) -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({
            "audio": { "improve": false },
            "timeline": {
                "segments": [{
                    "recordingSegment": 0,
                    "timescale": 1.0,
                    "start": start,
                    "end": end
                }],
                "zoomSegments": []
            }
        }))
        .unwrap()
    }

    async fn assert_prewarmed_timeline_range(start: f64, end: f64) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic.wav");
        let rate = cap_audio::AudioData::SAMPLE_RATE as usize;
        write_mono_wav(&path, rate);
        let loader = AudioLoader::deferred(path.clone(), "mic".into());
        let project = predecode_project(start, end);
        let repairs = vec![SegmentAudioTimingRepair::default()];
        let ranges = crate::segments::recording_track_ranges(&project, &repairs);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].mic.len(), 1);
        let (_project_tx, project_rx) = watch::channel(project.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let prewarm = RecordingAudioPrewarm::new(Arc::clone(&cancel));
        prewarm.start(&loader, &ranges[0].mic);
        let decodes = prewarm.take_decodes();
        assert_eq!(decodes.len(), 1);
        spawn_audio_prewarm(
            project_rx,
            decodes,
            ranges.clone(),
            repairs,
            Arc::new(Vec::new()),
            cancel,
        )
        .expect("the prewarm job should start")
        .await
        .unwrap();

        std::fs::remove_file(&path).unwrap();
        let requested = ranges[0]
            .mic
            .iter()
            .map(|(start, end)| *start..*end)
            .collect::<Vec<_>>();
        let decoded = loader.decode_ranges(&requested, None).unwrap().unwrap();
        assert_eq!(
            decoded.sample_slices().map(<[f32]>::len).sum::<usize>(),
            ((end - start) * rate as f64) as usize
        );
    }

    #[tokio::test]
    async fn segment_setup_prewarms_audio_before_decoder_setup_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let project_path = dir.path().join("fixture.cap");
        std::fs::create_dir_all(&project_path).unwrap();
        let mut recording_meta = crate::completed_audio::tests::metadata();
        recording_meta.project_path = project_path.clone();
        let segments = crate::completed_audio::tests::segments_mut(&mut recording_meta);
        segments.truncate(1);
        segments[0].display.path = "display.mp4".into();
        segments[0].camera = None;
        segments[0].system_audio = None;
        segments[0].mic.as_mut().unwrap().path = "mic.wav".into();

        let rate = cap_audio::AudioData::SAMPLE_RATE as usize;
        let audio_path = project_path.join("mic.wav");
        write_mono_wav(&audio_path, rate);
        std::fs::write(project_path.join("display.mp4"), []).unwrap();
        let project = predecode_project(0.0, 1.0);
        let cancel = Arc::new(AtomicBool::new(false));
        let prewarm = RecordingAudioPrewarm::new(cancel);
        let result = create_segments_with_audio(
            &recording_meta,
            recording_meta.studio_meta().unwrap(),
            true,
            true,
            SegmentAudioDecode::Deferred,
            None,
            SegmentPlaybackAudioSetup {
                project: Some(&project),
                prewarm: Some(&prewarm),
            },
        )
        .await;
        assert!(result.is_err());

        let decodes = prewarm.take_decodes();
        assert_eq!(decodes.len(), 1);
        let decoded = decodes
            .into_iter()
            .next()
            .unwrap()
            .await
            .unwrap()
            .expect("the audio prewarm should finish independently of decoder setup");
        assert_eq!(
            decoded.sample_slices().map(<[f32]>::len).sum::<usize>(),
            rate
        );
    }

    #[tokio::test]
    async fn muted_start_still_monitors_later_range_changes() {
        let mut project = predecode_project(0.0, 1.0);
        project.audio.mute = true;
        let repairs = vec![SegmentAudioTimingRepair::default()];
        let ranges = crate::segments::recording_track_ranges(&project, &repairs);
        let (tx, rx) = watch::channel(project);
        let cancel = Arc::new(AtomicBool::new(false));
        let media = Arc::new(Vec::new());
        assert!(
            spawn_audio_prewarm(
                rx,
                vec![],
                ranges,
                repairs,
                Arc::clone(&media),
                Arc::clone(&cancel)
            )
            .is_none()
        );
        tx.send_replace(predecode_project(0.0, 1.0));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !cancel.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn prewarm_observes_corrections_before_setup_and_trims_after_idle() {
        for corrected_during_setup in [true, false] {
            let project = predecode_project(0.0, 1.0);
            let repairs = vec![SegmentAudioTimingRepair::default()];
            let ranges = crate::segments::recording_track_ranges(&project, &repairs);
            let (tx, rx) = watch::channel(project);
            let cancel = Arc::new(AtomicBool::new(false));
            if corrected_during_setup {
                tx.send_replace(predecode_project(0.0, 0.5));
            }
            spawn_audio_prewarm(
                rx,
                vec![tokio::spawn(async { None })],
                ranges,
                repairs,
                Arc::new(Vec::new()),
                Arc::clone(&cancel),
            )
            .unwrap()
            .await
            .unwrap();
            if !corrected_during_setup {
                assert!(!cancel.load(Ordering::Acquire));
                tx.send_replace(predecode_project(0.0, 0.5));
            }
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while !cancel.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("stale prewarm was not cancelled");
        }
    }

    #[tokio::test]
    async fn audio_prewarm_decodes_the_full_untrimmed_timeline_range() {
        assert_prewarmed_timeline_range(0.0, 1.0).await;
    }

    #[tokio::test]
    async fn audio_prewarm_decodes_only_the_trimmed_timeline_range() {
        assert_prewarmed_timeline_range(0.25, 0.75).await;
    }

    #[test]
    fn shared_timing_repairs_preserve_track_index_and_legacy_precedence() {
        let mut meta = crate::completed_audio::tests::metadata();
        let structured = AudioGapSummary {
            total_overlap_trimmed_ms: 867,
            startup_overlap_trimmed_ms: 867,
            overlap_dropped_frames: 3,
            startup_overlap_drops: 3,
        };
        crate::completed_audio::tests::segments_mut(&mut meta)[0]
            .mic
            .as_mut()
            .unwrap()
            .gap_summary = Some(structured);
        let log = (0..3).map(|_| "segment{index=0}:mic-out: Dropping overlapping audio frame frame_count=1 overlap_ms=100\nsegment{index=1}:system-audio-out: Dropping overlapping audio frame frame_count=1 overlap_ms=50\n").collect::<String>();
        let repairs = segment_audio_timing_repairs(meta.studio_meta().unwrap(), Some(&log));
        assert_eq!(
            repairs,
            vec![
                SegmentAudioTimingRepair {
                    mic_offset_secs: -0.867,
                    system_audio_offset_secs: 0.0
                },
                SegmentAudioTimingRepair {
                    mic_offset_secs: 0.0,
                    system_audio_offset_secs: -0.15
                }
            ]
        );
        let without_log = segment_audio_timing_repairs(meta.studio_meta().unwrap(), None);
        assert_eq!(without_log[0].mic_offset_secs, -0.867);
        assert_eq!(without_log[1], SegmentAudioTimingRepair::default());
    }

    fn preview_cursor_events() -> Arc<CursorEvents> {
        Arc::new(CursorEvents {
            moves: [
                (0.0, 0.1, 0.2, "arrow"),
                (100.0, 0.3, 0.4, "arrow"),
                (100.0, 0.4, 0.3, "hand"),
                (300.0, 0.8, 0.6, "hand"),
                (1500.0, 0.6, 0.2, "arrow"),
                (1600.0, 0.2, 0.8, "arrow"),
            ]
            .into_iter()
            .map(|(time_ms, x, y, cursor_id)| CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: cursor_id.to_string(),
                time_ms,
                x,
                y,
            })
            .collect(),
            clicks: [
                (80.0, true),
                (240.0, false),
                (1400.0, true),
                (1550.0, false),
            ]
            .into_iter()
            .map(|(time_ms, down)| CursorClickEvent {
                active_modifiers: Vec::new(),
                cursor_id: "arrow".to_string(),
                cursor_num: 0,
                time_ms,
                down,
            })
            .collect(),
        })
    }

    #[test]
    fn hover_analysis_runs_for_the_base_cursor_or_any_cursor_style() {
        let mut project = ProjectConfiguration::default();
        assert!(wants_hover_analysis(&project));
        project.cursor.hover_anchors = false;
        assert!(!wants_hover_analysis(&project));
        project.cursor.hover_anchors = true;
        project.cursor.interaction_anchors = false;
        assert!(!wants_hover_analysis(&project));

        let styled: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "cursor": { "interactionAnchors": true },
            "timeline": { "segments": [], "zoomSegments": [], "styleSegments": [{
                "start": 1.0, "end": 2.0,
                "overrides": { "cursor": { "interactionAnchors": true, "hoverAnchors": true } }
            }] }
        }))
        .unwrap();
        assert!(!styled.cursor.hover_anchors);
        assert!(wants_hover_analysis(&styled));

        let mut disabled = styled.clone();
        disabled.timeline.as_mut().unwrap().style_segments[0].enabled = false;
        assert!(!wants_hover_analysis(&disabled));
        let mut empty = styled;
        empty.timeline.as_mut().unwrap().style_segments[0].end = 1.0;
        assert!(!wants_hover_analysis(&empty));
    }

    #[test]
    fn cursor_timeline_memo_builds_once_per_settings_and_hover_changes() {
        let cursor = preview_cursor_events();
        let hover_changes = HoverChanges::default();
        let mut project = ProjectConfiguration::default();
        let memo = CursorTimelineMemo::default();
        let first = memo.get(&cursor, &hover_changes, &project.cursor);

        // The same settings hand the same timeline back, with no rebuild.
        assert!(Arc::ptr_eq(
            &first,
            &memo.get(&cursor, &hover_changes, &project.cursor)
        ));
        // Settings the timeline does not depend on leave it alone.
        project.cursor.hide = !project.cursor.hide;
        project.cursor.size += 1;
        project.cursor.motion_blur += 0.1;
        assert!(Arc::ptr_eq(
            &first,
            &memo.get(&cursor, &hover_changes, &project.cursor)
        ));

        // A spring change is another timeline, and going back finds the
        // first one still kept.
        project.cursor.tension += 10.0;
        let stiffer = memo.get(&cursor, &hover_changes, &project.cursor);
        assert!(!Arc::ptr_eq(&first, &stiffer));
        project.cursor.tension -= 10.0;
        assert!(Arc::ptr_eq(
            &first,
            &memo.get(&cursor, &hover_changes, &project.cursor)
        ));

        // So is the trailing follow.
        project.cursor.follow = cap_project::CursorFollow::Trailing;
        let trailing = memo.get(&cursor, &hover_changes, &project.cursor);
        assert!(!Arc::ptr_eq(&first, &trailing));
        assert!(Arc::ptr_eq(
            &trailing,
            &memo.get(&cursor, &hover_changes, &project.cursor)
        ));

        // New hover changes rebuild it once.
        hover_changes.replace(vec![250.0]);
        let rehovered = memo.get(&cursor, &hover_changes, &project.cursor);
        assert!(!Arc::ptr_eq(&trailing, &rehovered));
        assert!(Arc::ptr_eq(
            &rehovered,
            &memo.get(&cursor, &hover_changes, &project.cursor)
        ));
    }

    #[test]
    fn cursor_timeline_memo_matches_a_fresh_build() {
        let cursor = preview_cursor_events();
        let hover_changes = HoverChanges::new(vec![120.0, 900.0]);
        let mut project = ProjectConfiguration::default();
        for follow in [
            cap_project::CursorFollow::default(),
            cap_project::CursorFollow::Trailing,
        ] {
            for (interaction_anchors, hover_anchors) in
                [(false, false), (true, false), (true, true)]
            {
                project.cursor.follow = follow;
                project.cursor.interaction_anchors = interaction_anchors;
                project.cursor.hover_anchors = hover_anchors;
                let memo = CursorTimelineMemo::default();
                // Asked twice, so the second answer is the kept one.
                memo.get(&cursor, &hover_changes, &project.cursor);
                let kept = memo.get(&cursor, &hover_changes, &project.cursor);
                let fresh = CursorTimelineMemo::fresh(&cursor, &hover_changes, &project.cursor);

                for step in -20..=400 {
                    let time = step as f32 * 0.005;
                    match (kept.interpolate(time), fresh.interpolate(time)) {
                        (Some(actual), Some(expected)) => {
                            assert_eq!(
                                actual.position.coord.x.to_bits(),
                                expected.position.coord.x.to_bits()
                            );
                            assert_eq!(
                                actual.position.coord.y.to_bits(),
                                expected.position.coord.y.to_bits()
                            );
                            assert_eq!(actual.velocity.x.to_bits(), expected.velocity.x.to_bits());
                            assert_eq!(actual.velocity.y.to_bits(), expected.velocity.y.to_bits());
                            assert_eq!(actual.cursor_id, expected.cursor_id);
                        }
                        (None, None) => {}
                        _ => panic!("kept cursor presence differed at {time} ({follow:?})"),
                    }
                }
            }
        }
    }

    #[test]
    fn the_preview_takes_its_timeline_from_the_shared_memo() {
        let cursor = preview_cursor_events();
        let hover_changes = HoverChanges::default();
        let project = ProjectConfiguration::default();
        let memo = CursorTimelineMemo::default();
        let mut cache = PreviewCursorCache::default();
        let previewed = cache
            .get_from(0, &cursor, &hover_changes, &project, Some(&memo))
            .unwrap();
        // What playback asks the memo for is the timeline the preview built.
        assert!(Arc::ptr_eq(
            &previewed,
            &memo.get(&cursor, &hover_changes, &project.cursor)
        ));
        // A preview cache that lost its entry finds it there too.
        let mut emptied = PreviewCursorCache::default();
        assert!(Arc::ptr_eq(
            &previewed,
            &emptied
                .get_from(0, &cursor, &hover_changes, &project, Some(&memo))
                .unwrap()
        ));
    }

    #[test]
    fn preview_cursor_cache_reuses_effective_settings() {
        let cursor = preview_cursor_events();
        let mut project = ProjectConfiguration::default();
        let mut cache = PreviewCursorCache::default();
        let first = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();

        project.cursor.hide = !project.cursor.hide;
        project.cursor.size += 1;
        project.cursor.rotation_amount += 0.1;
        project.cursor.stop_movement_in_last_seconds = Some(0.5);
        project.cursor.click_spring = Some(project.cursor.click_spring_config());
        project.background.padding += 1.0;
        project.audio.mic_volume_db += 1.0;
        project.cursor.motion_blur += 0.1;
        let repeated = cache
            .get(0, &Arc::clone(&cursor), &HoverChanges::default(), &project)
            .unwrap();

        assert!(Arc::ptr_eq(&first, &repeated));
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn preview_cursor_cache_invalidates_each_spring_parameter() {
        let cursor = preview_cursor_events();
        let project = ProjectConfiguration::default();
        let changes: [fn(&mut CursorConfiguration); 6] = [
            |cursor| cursor.tension += 1.0,
            |cursor| cursor.mass += 1.0,
            |cursor| cursor.friction += 1.0,
            |cursor| {
                cursor
                    .click_spring
                    .get_or_insert_with(Default::default)
                    .tension += 1.0;
            },
            |cursor| {
                cursor
                    .click_spring
                    .get_or_insert_with(Default::default)
                    .mass += 1.0;
            },
            |cursor| {
                cursor
                    .click_spring
                    .get_or_insert_with(Default::default)
                    .friction += 1.0;
            },
        ];

        for change in changes {
            let mut cache = PreviewCursorCache::default();
            let first = cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .unwrap();
            let mut changed = project.clone();
            change(&mut changed.cursor);
            let updated = cache
                .get(0, &cursor, &HoverChanges::default(), &changed)
                .unwrap();

            assert!(!Arc::ptr_eq(&first, &updated));
            assert!(Arc::ptr_eq(
                &updated,
                &cache
                    .get(0, &cursor, &HoverChanges::default(), &changed)
                    .unwrap()
            ));
            assert_eq!(cache.entries.len(), 1);
        }
    }

    #[test]
    fn preview_cursor_cache_bypasses_raw_mode_without_retaining_cursor_data() {
        let cursor = preview_cursor_events();
        let mut project = ProjectConfiguration::default();
        let mut cache = PreviewCursorCache::default();
        let smoothed = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        let smoothed_weak = Arc::downgrade(&smoothed);
        drop(smoothed);
        drop(
            cache
                .get(1, &cursor, &HoverChanges::default(), &project)
                .unwrap(),
        );
        project.cursor.raw = true;

        assert!(
            cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .is_none()
        );
        assert!(cache.entries.is_empty());
        assert!(smoothed_weak.upgrade().is_none());
        assert_eq!(Arc::strong_count(&cursor), 1);
        let order = cache.event_order(&cursor);
        assert_eq!(order, CursorEventOrder::new(&cursor));
        assert_ne!(order, CursorEventOrder::default());
        assert_eq!(cache.event_order(&cursor), order);
        assert_eq!(cache.event_orders.len(), 1);
        assert_eq!(Arc::strong_count(&cursor), 1);

        let mut reversed = CursorEvents::clone(&cursor);
        reversed.moves.reverse();
        reversed.clicks.reverse();
        let replaced = Arc::new(reversed);
        assert_eq!(cache.event_order(&replaced), CursorEventOrder::default());
        assert_eq!(cache.event_orders.len(), 2);
        assert_eq!(Arc::strong_count(&replaced), 1);

        project.cursor.tension += 1.0;
        project.cursor.click_spring = Some(cap_project::ClickSpringConfig {
            tension: 900.0,
            mass: 2.0,
            friction: 60.0,
        });
        assert!(
            cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .is_none()
        );
        assert!(cache.entries.is_empty());
        assert_eq!(Arc::strong_count(&cursor), 1);

        project.cursor.raw = false;
        assert!(
            cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .is_some()
        );
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn preview_cursor_cache_retains_raw_source_for_style_smoothing() {
        let cursor = preview_cursor_events();
        let mut project = ProjectConfiguration::default();
        project.cursor.raw = true;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [], "zoomSegments": [],
                "styleSegments": [{
                    "start": 1.0, "end": 2.0,
                    "overrides": { "cursor": { "raw": false } }
                }]
            }))
            .unwrap(),
        );
        let mut cache = PreviewCursorCache::default();
        let first = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        let second = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let raw = PrecomputedCursorTimeline::new(&cursor, None, None);
        for time in [0.0, 0.5, 1.0, 1.5, 2.5] {
            let actual = first.interpolate(time).unwrap();
            let expected = raw.interpolate(time).unwrap();
            assert_eq!(
                actual.position.coord.x.to_bits(),
                expected.position.coord.x.to_bits()
            );
            assert_eq!(
                actual.position.coord.y.to_bits(),
                expected.position.coord.y.to_bits()
            );
            assert_eq!(actual.velocity.x.to_bits(), expected.velocity.x.to_bits());
            assert_eq!(actual.velocity.y.to_bits(), expected.velocity.y.to_bits());
            assert_eq!(actual.cursor_id, expected.cursor_id);
        }
        project.cursor.raw = false;
        let smoothed = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &smoothed));
        project.cursor.raw = true;
        project.timeline.as_mut().unwrap().style_segments[0].enabled = false;
        assert!(
            cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .is_none()
        );
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn raw_preview_cache_ignores_invalid_disabled_and_raw_styles() {
        let cursor = preview_cursor_events();
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "cursor": { "raw": true },
            "timeline": { "segments": [], "zoomSegments": [], "styleSegments": [{
                "start": 1.0, "end": 2.0, "overrides": { "cursor": { "raw": false } }
            }] }
        }))
        .unwrap();
        for (start, end, enabled, raw) in [
            (1.0, 2.0, false, false),
            (1.0, 1.0, true, false),
            (2.0, 1.0, true, false),
            (f64::NAN, 2.0, true, false),
            (1.0, f64::INFINITY, true, false),
            (1.0, 2.0, true, true),
        ] {
            let style = &mut project.timeline.as_mut().unwrap().style_segments[0];
            style.start = start;
            style.end = end;
            style.enabled = enabled;
            style.overrides.cursor.as_mut().unwrap().raw = raw;
            let mut cache = PreviewCursorCache::default();
            assert!(
                cache
                    .get(0, &cursor, &HoverChanges::default(), &project)
                    .is_none()
            );
            assert!(cache.entries.is_empty());
        }
    }

    #[test]
    fn preview_cursor_cache_bypasses_empty_moves_without_retaining_cursor_data() {
        let cursor = preview_cursor_events();
        let empty = Arc::new(CursorEvents {
            moves: Vec::new(),
            clicks: cursor.clicks.clone(),
        });
        let project = ProjectConfiguration::default();
        let mut cache = PreviewCursorCache::default();
        drop(
            cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .unwrap(),
        );
        let other_segment = cache
            .get(1, &cursor, &HoverChanges::default(), &project)
            .unwrap();

        assert!(
            cache
                .get(0, &empty, &HoverChanges::default(), &project)
                .is_none()
        );
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(Arc::strong_count(&empty), 1);
        assert!(Arc::ptr_eq(
            &other_segment,
            &cache
                .get(1, &cursor, &HoverChanges::default(), &project)
                .unwrap()
        ));
    }

    #[test]
    fn preview_cursor_cache_distinguishes_cursor_identity_and_segments() {
        let cursor = preview_cursor_events();
        let project = ProjectConfiguration::default();
        let mut cache = PreviewCursorCache::default();
        let first = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        let replacement = Arc::new((*cursor).clone());
        let replaced = cache
            .get(0, &replacement, &HoverChanges::default(), &project)
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &replaced));
        assert_eq!(cache.entries.len(), 1);

        let second_segment = cache
            .get(1, &replacement, &HoverChanges::default(), &project)
            .unwrap();
        assert!(!Arc::ptr_eq(&replaced, &second_segment));
        assert!(Arc::ptr_eq(
            &replaced,
            &cache
                .get(0, &replacement, &HoverChanges::default(), &project)
                .unwrap()
        ));
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn preview_cursor_cache_evicts_the_least_recent_segment() {
        let cursor = preview_cursor_events();
        let project = ProjectConfiguration::default();
        let mut cache = PreviewCursorCache::default();
        let first = cache
            .get(0, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        let second = cache
            .get(1, &cursor, &HoverChanges::default(), &project)
            .unwrap();
        let second_weak = Arc::downgrade(&second);
        drop(second);

        assert!(Arc::ptr_eq(
            &first,
            &cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .unwrap()
        ));
        drop(
            cache
                .get(2, &cursor, &HoverChanges::default(), &project)
                .unwrap(),
        );

        assert!(second_weak.upgrade().is_none());
        assert_eq!(cache.entries.len(), PREVIEW_CURSOR_CACHE_CAPACITY);
        assert!(Arc::ptr_eq(
            &first,
            &cache
                .get(0, &cursor, &HoverChanges::default(), &project)
                .unwrap()
        ));
    }

    #[test]
    fn preview_cursor_cache_matches_fresh_interpolation_across_seeks_and_modes() {
        let mut project = ProjectConfiguration::default();
        let mut cache = PreviewCursorCache::default();
        for cursor in [preview_cursor_events(), Arc::new(CursorEvents::default())] {
            for (raw, click_spring) in [
                (false, None),
                (
                    false,
                    Some(cap_project::ClickSpringConfig {
                        tension: 720.0,
                        mass: 2.0,
                        friction: 55.0,
                    }),
                ),
                (true, None),
            ] {
                project.cursor.raw = raw;
                project.cursor.click_spring = click_spring;
                let cached = cache.get(0, &cursor, &HoverChanges::default(), &project);
                if raw || cursor.moves.is_empty() {
                    assert!(cached.is_none());
                    continue;
                }
                let cached = cached.unwrap();
                let fresh = PrecomputedCursorTimeline::new_with_anchors(
                    &cursor,
                    (!raw).then_some(SpringMassDamperSimulationConfig {
                        tension: project.cursor.tension,
                        mass: project.cursor.mass,
                        friction: project.cursor.friction,
                    }),
                    Some(project.cursor.click_spring_config()),
                    cap_rendering::CursorAnchors::from_config(&project.cursor),
                    &[],
                );

                for time in [1.5, 0.0, 0.08, 0.1, 0.23, 0.24, 0.3, 1.0, 1.6, 2.5, -1.0] {
                    match (cached.interpolate(time), fresh.interpolate(time)) {
                        (Some(actual), Some(expected)) => {
                            assert_eq!(
                                actual.position.coord.x.to_bits(),
                                expected.position.coord.x.to_bits()
                            );
                            assert_eq!(
                                actual.position.coord.y.to_bits(),
                                expected.position.coord.y.to_bits()
                            );
                            assert_eq!(actual.velocity.x.to_bits(), expected.velocity.x.to_bits());
                            assert_eq!(actual.velocity.y.to_bits(), expected.velocity.y.to_bits());
                            assert_eq!(actual.cursor_id, expected.cursor_id);
                        }
                        (None, None) => {}
                        _ => panic!("cached cursor presence differed at {time}"),
                    }
                }
            }
        }
    }

    #[test]
    fn preview_project_snapshot_is_shared_until_the_project_changes() {
        let (_untouched_tx, untouched_rx) = watch::channel(ProjectConfiguration::default());
        let (edited_tx, edited_rx) = watch::channel(ProjectConfiguration::default());
        edited_tx.send_modify(|project| project.background.padding = 12.0);

        for (mut project_rx, padding) in [(untouched_rx, 0.0), (edited_rx, 12.0)] {
            let mut snapshot = Arc::new(project_rx.borrow_and_update().clone());
            let initial = Arc::clone(&snapshot);
            for _ in 0..3 {
                assert!(refresh_project_snapshot(&mut project_rx, &mut snapshot).is_none());
                assert!(Arc::ptr_eq(&snapshot, &initial));
            }
            assert_eq!(snapshot.background.padding, padding);
        }
    }

    #[test]
    fn preview_project_snapshot_refreshes_once_to_the_latest_project() {
        let (project_tx, mut project_rx) = watch::channel(ProjectConfiguration::default());
        let mut snapshot = Arc::new(project_rx.borrow_and_update().clone());
        let initial = Arc::clone(&snapshot);

        for padding in [4.0, 8.0, 16.0] {
            project_tx.send_modify(|project| project.background.padding = padding);
        }

        let previous = refresh_project_snapshot(&mut project_rx, &mut snapshot).unwrap();
        assert!(Arc::ptr_eq(&previous, &initial));
        assert!(!Arc::ptr_eq(&snapshot, &initial));
        assert_eq!(snapshot.background.padding, 16.0);
        assert_eq!(initial.background.padding, 0.0);

        let refreshed = Arc::clone(&snapshot);
        assert!(refresh_project_snapshot(&mut project_rx, &mut snapshot).is_none());
        assert!(Arc::ptr_eq(&snapshot, &refreshed));
    }

    #[test]
    fn audio_timing_repair_uses_startup_trimmed_overlap() {
        let summary = AudioGapSummary {
            total_overlap_trimmed_ms: 1_667,
            startup_overlap_trimmed_ms: 867,
            overlap_dropped_frames: 23,
            startup_overlap_drops: 23,
        };

        assert_eq!(audio_timing_repair_offset(Some(&summary)), -0.867);
    }

    #[test]
    fn legacy_audio_timing_repair_reads_startup_trimmed_overlap_from_log() {
        let log = r#"
2026-06-01T12:37:20.016795Z DEBUG recording:studio_recording:segment{index=0}:mic-out:{task="mux-audio"}: cap_recording::output_pipeline::core: Trimmed overlapping audio frame frame_count=1 overlap_ms=34 frame_samples=1680 trim_samples=1656 kept_samples=24
2026-06-01T12:37:20.051756Z DEBUG recording:studio_recording:segment{index=0}:mic-out:{task="mux-audio"}: cap_recording::output_pipeline::core: Dropping overlapping audio frame frame_count=2 overlap_ms=35 frame_samples=1680 trim_samples=1680
2026-06-01T12:37:20.086773Z DEBUG recording:studio_recording:segment{index=0}:mic-out:{task="mux-audio"}: cap_recording::output_pipeline::core: Dropping overlapping audio frame frame_count=2 overlap_ms=35 frame_samples=1680 trim_samples=1680
2026-06-01T12:37:20.121809Z DEBUG recording:studio_recording:segment{index=0}:mic-out:{task="mux-audio"}: cap_recording::output_pipeline::core: Dropping overlapping audio frame frame_count=2 overlap_ms=35 frame_samples=1680 trim_samples=1680
2026-06-01T12:37:30.121809Z DEBUG recording:studio_recording:segment{index=0}:mic-out:{task="mux-audio"}: cap_recording::output_pipeline::core: Dropping overlapping audio frame frame_count=50 overlap_ms=800 frame_samples=1680 trim_samples=1680
"#;

        let summary = legacy_audio_gap_summary_from_log(log, 0, LegacyAudioLogTrack::Mic).unwrap();

        assert_eq!(summary.total_overlap_trimmed_ms, 939);
        assert_eq!(summary.startup_overlap_trimmed_ms, 139);
        assert_eq!(summary.overlap_dropped_frames, 4);
        assert_eq!(summary.startup_overlap_drops, 3);
        assert_eq!(audio_timing_repair_offset(Some(&summary)), -0.139);
        assert_eq!(
            legacy_audio_gap_summary_from_log(log, 0, LegacyAudioLogTrack::SystemAudio),
            None
        );
    }

    #[test]
    fn audio_timing_repair_ignores_missing_summary() {
        assert_eq!(audio_timing_repair_offset(None), 0.0);
    }

    #[test]
    fn audio_timing_repair_ignores_overlap_without_startup_signature() {
        let summary = AudioGapSummary {
            total_overlap_trimmed_ms: 867,
            startup_overlap_trimmed_ms: 867,
            overlap_dropped_frames: 23,
            startup_overlap_drops: 0,
        };

        assert_eq!(audio_timing_repair_offset(Some(&summary)), 0.0);
    }

    #[test]
    fn audio_timing_repair_ignores_trim_outside_expected_range() {
        let too_small = AudioGapSummary {
            total_overlap_trimmed_ms: MIN_STALE_STARTUP_TRIMMED_MS - 1,
            startup_overlap_trimmed_ms: MIN_STALE_STARTUP_TRIMMED_MS - 1,
            overlap_dropped_frames: 5,
            startup_overlap_drops: 5,
        };
        assert_eq!(audio_timing_repair_offset(Some(&too_small)), 0.0);

        let too_large = AudioGapSummary {
            total_overlap_trimmed_ms: MAX_STALE_STARTUP_REPAIR_MS + 1,
            startup_overlap_trimmed_ms: MAX_STALE_STARTUP_REPAIR_MS + 1,
            overlap_dropped_frames: 5,
            startup_overlap_drops: 5,
        };
        assert_eq!(audio_timing_repair_offset(Some(&too_large)), 0.0);
    }
}

#[cfg(test)]
mod initial_clip_configuration_tests {
    use super::*;

    fn metadata(with_ids: bool) -> StudioRecordingMeta {
        serde_json::from_value(serde_json::json!({
            "segments": [{
                "display": {"path": "display.mp4", "fps": 30, "start_time": 1.23456789},
                "camera": {"path": "camera.mp4", "fps": 24, "start_time": 0.987654321, "device_id": with_ids.then_some("camera")},
                "mic": {"path": "mic.m4a", "start_time": 0.876543219, "device_id": with_ids.then_some("mic")},
                "system_audio": {"path": "system.m4a", "start_time": 1.111111111}
            }],
            "cursors": {}
        })).unwrap()
    }

    fn assert_bits(clips: &[cap_project::ClipConfiguration], calibration: f32) {
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].index, 0);
        assert!(clips[0].offsets_auto_calculated);
        assert_eq!(clips[0].offsets.camera.to_bits(), 0.0_f32.to_bits());
        assert_eq!(
            clips[0].offsets.mic.to_bits(),
            (((1.23456789_f64 - 0.876543219) as f32) + calibration).to_bits()
        );
        assert_eq!(
            clips[0].offsets.system_audio.to_bits(),
            (((1.23456789_f64 - 1.111111111) as f32) + calibration).to_bits()
        );
    }

    #[test]
    fn calibration_projection_preserves_store_location_confidence_and_cast_order_without_writes() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("recordings/test.cap");
        std::fs::create_dir_all(&project).unwrap();
        let config = project.join("project-config.json");
        std::fs::write(&config, b"untouched config sentinel").unwrap();
        let mut store = cap_audio::CalibrationStore::new();
        for confidence in [0.49, 0.5, 1.0] {
            let offset = -0.03123456789_f64;
            store.update_calibration(&cap_audio::DeviceSyncCalibration {
                camera_id: "camera".into(),
                microphone_id: "mic".into(),
                measured_offset_secs: offset,
                confidence,
                measurement_count: 3,
            });
            store.save(directory.path()).unwrap();
            let saved = std::fs::read(directory.path().join("sync_calibrations.json")).unwrap();
            let clips = initial_clip_configuration(&project, &metadata(true));
            assert_bits(
                &clips,
                if confidence >= 0.5 {
                    offset as f32
                } else {
                    0.0
                },
            );
            assert_eq!(
                std::fs::read(&config).unwrap(),
                b"untouched config sentinel"
            );
            assert_eq!(
                std::fs::read(directory.path().join("sync_calibrations.json")).unwrap(),
                saved
            );
        }
    }

    #[test]
    fn missing_store_invalid_store_and_missing_device_ids_keep_uncalibrated_offsets() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("recordings/test.cap");
        assert_bits(&initial_clip_configuration(&project, &metadata(true)), 0.0);
        assert!(!directory.path().join("sync_calibrations.json").exists());
        std::fs::write(
            directory.path().join("sync_calibrations.json"),
            b"malformed",
        )
        .unwrap();
        assert_bits(&initial_clip_configuration(&project, &metadata(true)), 0.0);
        let mut store = cap_audio::CalibrationStore::new();
        store.update_calibration(&cap_audio::DeviceSyncCalibration {
            camera_id: "camera".into(),
            microphone_id: "mic".into(),
            measured_offset_secs: 0.7,
            confidence: 1.0,
            measurement_count: 2,
        });
        store.save(directory.path()).unwrap();
        assert_bits(&initial_clip_configuration(&project, &metadata(false)), 0.0);
        assert!(!project.exists());
    }

    #[test]
    fn legacy_single_segment_and_missing_timing_preserve_their_default_offsets() {
        let directory = tempfile::tempdir().unwrap();
        let single: StudioRecordingMeta = serde_json::from_value(serde_json::json!({
            "display": {"path": "display.mp4", "fps": 30}
        }))
        .unwrap();
        let clips = initial_clip_configuration(directory.path(), &single);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].index, 0);
        assert!(!clips[0].offsets_auto_calculated);
        assert_eq!(
            [
                clips[0].offsets.camera,
                clips[0].offsets.mic,
                clips[0].offsets.system_audio
            ],
            [0.0; 3]
        );
        let mut multiple = metadata(true);
        let StudioRecordingMeta::MultipleSegments { inner } = &mut multiple else {
            panic!("Expected indexed metadata")
        };
        inner.segments[0].camera.as_mut().unwrap().start_time = None;
        let clips = initial_clip_configuration(directory.path(), &multiple);
        assert!(clips[0].offsets_auto_calculated);
        assert_eq!(
            [
                clips[0].offsets.camera,
                clips[0].offsets.mic,
                clips[0].offsets.system_audio
            ],
            [0.0; 3]
        );
    }
}
