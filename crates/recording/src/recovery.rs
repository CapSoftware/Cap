use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use cap_enc_ffmpeg::RelocatableSource;
use cap_enc_ffmpeg::fragmented_mp4::{read_fragment_prefix, tail_is_complete};
use cap_enc_ffmpeg::remux::{
    concatenate_audio_to_ogg, concatenate_m4s_segments_with_init,
    concatenate_m4s_segments_with_init_validated, concatenate_video_fragments,
    concatenate_video_fragments_on_timeline, get_media_duration, get_video_base_fps,
    merge_video_audio, probe_media_valid, probe_video_can_decode, probe_video_seek_points,
    remux_file,
};
use cap_project::{
    AudioMeta, Cursors, MultipleSegment, MultipleSegments, ProjectConfiguration, RecordingMeta,
    RecordingMetaInner, StudioRecordingMeta, StudioRecordingStatus, TimelineConfiguration,
    TimelineSegment, VideoMeta,
};
use relative_path::RelativePathBuf;
use tracing::{debug, warn};

use crate::output_pipeline::{HealthSender, PipelineHealthEvent, emit_health};
use crate::studio_recording::CompletedRecording;

mod instant_scratch;
mod prefix;
mod preparing_observer;
mod preparing_projection;
mod recording_lock;
mod retirement;
#[cfg(any(windows, test))]
mod windows_links;

#[cfg(windows)]
pub use windows_links::check_recording_folder;

type PreparingRecoveryLock = retirement::RecoveryLease;

pub use preparing_observer::{
    LivePreparingStudioSources, PreparingAudioLease, PreparingAudioTrack, PreparingSidecarKind,
    PreparingSidecarLease, PreparingStudioIdentity, PreparingStudioJob, PreparingStudioObserver,
    PreparingStudioSources, PreparingStudioState, PreparingVideoLease, PreparingVideoTrack,
};
pub use preparing_projection::{
    PreparingAudioInput, PreparingCursorImage, PreparingStudioSegment, PreparingVideoInput,
};
pub use recording_lock::{RecordingLock, RecordingLockHolder, is_recording_elsewhere};
#[cfg(target_os = "macos")]
pub(crate) use recording_lock::{WriterPin, writer_elsewhere};

/// Studio projects whose stop returned while their tracks were still
/// writing. Recovery leaves them alone until the stop completes, since it
/// would otherwise publish media that is still being written.
#[cfg(windows)]
pub mod finishing {
    use std::{
        path::{Path, PathBuf},
        sync::{Mutex, MutexGuard, PoisonError},
    };

    static PROJECTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    fn projects() -> MutexGuard<'static, Vec<PathBuf>> {
        PROJECTS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn key(project_path: &Path) -> PathBuf {
        project_path
            .canonicalize()
            .unwrap_or_else(|_| project_path.to_path_buf())
    }

    #[must_use]
    pub struct FinishingProject {
        key: PathBuf,
        path: PathBuf,
    }

    impl FinishingProject {
        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for FinishingProject {
        fn drop(&mut self) {
            let mut projects = projects();
            if let Some(index) = projects.iter().position(|key| *key == self.key) {
                projects.swap_remove(index);
            }
        }
    }

    pub fn register(project_path: &Path) -> FinishingProject {
        let key = key(project_path);
        projects().push(key.clone());
        FinishingProject {
            key,
            path: project_path.to_path_buf(),
        }
    }

    pub fn contains(project_path: &Path) -> bool {
        let key = key(project_path);
        projects().contains(&key)
    }

    pub(super) fn busy() -> super::RecoveryError {
        super::RecoveryError::Io(std::io::Error::other(
            "The recording is still finishing in this app; recovery waits until it completes",
        ))
    }
}

macro_rules! finalization_info {
    ($($arg:tt)*) => {
        tracing::info!(target: "cap_recording::recording_finalization", $($arg)*)
    };
}

#[derive(Debug, Clone)]
pub struct IncompleteRecording {
    pub project_path: PathBuf,
    pub meta: RecordingMeta,
    pub recoverable_segments: Vec<RecoverableSegment>,
    pub estimated_duration: Duration,
}

#[derive(Debug, Clone)]
pub struct RecoverableSegment {
    pub index: u32,
    pub display_fragments: Vec<PathBuf>,
    pub display_init_segment: Option<PathBuf>,
    pub camera_fragments: Option<Vec<PathBuf>>,
    pub camera_init_segment: Option<PathBuf>,
    pub mic_fragments: Option<Vec<PathBuf>>,
    pub system_audio_fragments: Option<Vec<PathBuf>>,
    pub cursor_path: Option<PathBuf>,
}

impl IncompleteRecording {
    pub fn is_audio_only(&self) -> bool {
        self.meta
            .studio_meta()
            .is_some_and(StudioRecordingMeta::is_audio_only)
    }

    pub fn has_recorded_picture(&self) -> bool {
        self.recoverable_segments
            .iter()
            .any(|segment| !segment.display_fragments.is_empty())
    }
}

impl RecoverableSegment {
    fn has_sound(&self) -> bool {
        self.mic_fragments.is_some() || self.system_audio_fragments.is_some()
    }

    fn has_sound_without_picture(&self) -> bool {
        self.display_fragments.is_empty() && self.has_sound()
    }
}

#[derive(Debug, Clone)]
pub struct RecoveredRecording {
    pub project_path: PathBuf,
    pub meta: StudioRecordingMeta,
}

#[derive(Debug, Clone)]
struct FragmentsInfo {
    fragments: Vec<PathBuf>,
    init_segment: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
enum RecoveryPurpose {
    Recover,
    Finalize,
    Salvage,
    SalvagePicture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoValidation {
    Full,
    Bounded,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryCopyDurability {
    Durable,
    Deferred,
}

impl RecoveryPurpose {
    fn video_validation(self, status: Option<StudioRecordingStatus>) -> VideoValidation {
        match (self, status) {
            (Self::Finalize, Some(StudioRecordingStatus::NeedsRemux)) => VideoValidation::Bounded,
            _ => VideoValidation::Full,
        }
    }

    fn keeps_failed_tracks_out(self) -> bool {
        !matches!(self, Self::Salvage | Self::SalvagePicture)
    }

    fn stands_in_for_missing_picture(self, recording: &IncompleteRecording) -> bool {
        matches!(self, Self::Salvage) || recording.is_audio_only()
    }

    fn success_message(self) -> &'static str {
        match self {
            Self::Recover | Self::Salvage | Self::SalvagePicture => {
                "Successfully recovered recording"
            }
            Self::Finalize => "Successfully finalized fragmented recording",
        }
    }

    fn timeline_message(self) -> &'static str {
        match self {
            Self::Recover | Self::Salvage | Self::SalvagePicture => {
                "Created project configuration with timeline for recovered recording"
            }
            Self::Finalize => "Created project configuration with timeline for finalized recording",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Failed to concatenate video fragments: {0}")]
    VideoConcat(cap_enc_ffmpeg::remux::RemuxError),
    #[error("Failed to concatenate audio fragments: {0}")]
    AudioConcat(cap_enc_ffmpeg::remux::RemuxError),
    #[error("Failed to merge media streams: {0}")]
    MediaMerge(cap_enc_ffmpeg::remux::RemuxError),
    #[error("Failed to serialize meta: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("No recoverable segments found")]
    NoRecoverableSegments,
    #[error("Meta save failed at {}: {source}", path.display())]
    MetaSave {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("Requested recording track failed; partial media preserved: {0}")]
    RequiredTrackFailure(String),
    #[error("Recovery validation failed; original recording preserved: {0}")]
    Validation(String),
    #[error("Recovered video is not playable: {0}")]
    UnplayableVideo(String),
    #[error("This recording is still being recorded by another Cap process")]
    RecordingInProgress,
}

impl RecoveryError {
    fn meta_save(
        project_path: &Path,
        error: either::Either<serde_json::Error, std::io::Error>,
    ) -> Self {
        Self::MetaSave {
            path: project_path.join("recording-meta.json"),
            source: error.either_into(),
        }
    }
}

pub struct RecoveryManager;

/// Track start times the recorder writes beside an in-progress segment
/// (`crate::studio_recording::SegmentStartTimes`); the in-progress meta has
/// no segments, so this is what recovery aligns the tracks with.
pub const SEGMENT_START_TIMES_FILE: &str = "start-times.json";

/// Where [`RecoveryManager::salvage`] keeps a recovered recording's track
/// failure evidence, so it no longer blocks opening the recovered project.
pub const RECOVERED_DIAGNOSTICS_FILE: &str = "recording-diagnostics.recovered.json";

fn persisted_start_times(segment_dir: &Path) -> Option<crate::studio_recording::SegmentStartTimes> {
    let raw = std::fs::read(segment_dir.join(SEGMENT_START_TIMES_FILE)).ok()?;
    serde_json::from_slice(&raw)
        .inspect_err(|error| warn!(%error, "Ignoring unreadable segment start times"))
        .ok()
}

const EXPORT_SEEK_PROBE_SAMPLE_COUNT: usize = 8;

const STAND_IN_SCRATCH_DIR: &str = "display.stand-in";

/// Less sound than this is not worth a recording of its own.
const MIN_SOUND_WITHOUT_PICTURE: Duration = Duration::from_secs(1);

impl RecoveryManager {
    fn require_no_track_failure(project_path: &Path) -> Result<(), RecoveryError> {
        if let Ok(meta) = RecordingMeta::load_for_project(project_path)
            && let Some(studio) = meta.studio_meta()
        {
            return studio
                .ensure_ordinary_media_access(project_path)
                .map_err(RecoveryError::RequiredTrackFailure);
        }
        let path = project_path.join("recording-diagnostics.json");
        let raw = match std::fs::read(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let diagnostics: serde_json::Value = serde_json::from_slice(&raw)?;
        let failed = diagnostics
            .get("segments")
            .and_then(serde_json::Value::as_array)
            .is_none_or(|segments| {
                segments.iter().any(|segment| {
                    segment
                        .get("trackFailures")
                        .and_then(serde_json::Value::as_array)
                        .is_none_or(|failures| !failures.is_empty())
                })
            });
        if failed {
            return Err(RecoveryError::RequiredTrackFailure(
                "recording diagnostics retain a required-track failure".into(),
            ));
        }
        Ok(())
    }

    pub fn inspect_recording(project_path: &Path) -> Option<IncompleteRecording> {
        if !project_path.is_dir() {
            return None;
        }
        #[cfg(windows)]
        if finishing::contains(project_path) {
            return None;
        }

        let _lock = RecoveryLock::acquire(project_path).ok()?;

        if !project_path.join("recording-meta.json").exists() {
            return None;
        }

        let meta = RecordingMeta::load_for_project(project_path).ok()?;

        Self::analyze_incomplete(project_path, &meta)
    }

    pub fn find_incomplete_single(project_path: &Path) -> Option<IncompleteRecording> {
        if !project_path.is_dir() || completed_without_pending_recovery(project_path).ok()? {
            return None;
        }
        #[cfg(windows)]
        if finishing::contains(project_path) {
            return None;
        }

        let _lock = RecoveryLock::acquire(project_path).ok()?;

        if !project_path.join("recording-meta.json").exists() {
            return None;
        }

        let meta = RecordingMeta::load_for_project(project_path).ok()?;

        if let Some(studio_meta) = meta.studio_meta()
            && Self::should_check_for_recovery(&studio_meta.status())
        {
            Self::analyze_incomplete(project_path, &meta)
        } else {
            None
        }
    }

    pub fn remux_stopped_with_preparing(
        completed: &CompletedRecording,
        mut job: PreparingStudioJob,
    ) -> Result<bool, RecoveryError> {
        let matches = job.claimed().is_some_and(|claim| {
            claim.metadata().project_path == completed.project_path
                && serde_json::to_value(claim.metadata().studio_meta())
                    .ok()
                    .zip(serde_json::to_value(&completed.meta).ok())
                    .is_some_and(|(stopped, supplied)| stopped == supplied)
        });
        if !matches {
            job.unavailable(
                "The completed recording no longer matches its stopped snapshot".into(),
            );
            return Self::remux_if_needed(&completed.project_path);
        }
        Self::remux_with_preparing(&completed.project_path, Some(job))
    }

    pub fn audio_only_needs_recovery(project: &Path, meta: &RecordingMeta) -> bool {
        let Some(recording) = Self::analyze_incomplete(project, meta) else {
            return true;
        };
        Self::require_recoverable_tracks(&recording).is_err()
            || recording.recoverable_segments.iter().any(|segment| {
                segment.has_sound_without_picture()
                    || Self::audio_outlasts_standin(&recording, segment)
            })
    }

    /// Whether a fragmented Studio recording holds footage that reading its
    /// track directories directly (the editor reads `init.mp4` and the
    /// top-level `segment_*.m4s`) would leave out: the restart groups a
    /// respawned display muxer wrote under `display/respawn-*`, or a pending
    /// `segment_*.m4s.tmp` that recovery rescues. Such a recording has to go
    /// through recovery, which joins all of it.
    pub fn has_media_beyond_direct_read(project_path: &Path, meta: &StudioRecordingMeta) -> bool {
        let StudioRecordingMeta::MultipleSegments { inner } = meta else {
            return false;
        };
        let pending = |dir: &Path| {
            fragment_entries(dir).any(|(path, name)| {
                fragment_index_with_suffix(&name, ".m4s.tmp").is_some()
                    && is_salvageable_pending(dir, &path, true)
            })
        };
        inner.segments.iter().any(|segment| {
            let display = segment.display.path.to_path(project_path);
            let restarted = display.is_dir()
                && Self::respawn_directories(&display)
                    .iter()
                    .any(|(_, respawn)| {
                        fragment_entries(respawn).any(|(_, name)| {
                            fragment_index_with_suffix(&name, ".m4s").is_some()
                                || fragment_index_with_suffix(&name, ".m4s.tmp").is_some()
                        })
                    });
            restarted
                || std::iter::once(display)
                    .chain(
                        segment
                            .camera
                            .as_ref()
                            .map(|camera| camera.path.to_path(project_path)),
                    )
                    .any(|dir| dir.is_dir() && pending(&dir))
        })
    }

    /// Settles any recovery an earlier run left part way: an interrupted
    /// publication rolls back to the original layout, and original media an
    /// older build left in a `.recovery-*` backup moves back into the
    /// project. Call before deciding how to open a recording.
    pub fn restore_interrupted_recovery(project_path: &Path) -> Result<(), RecoveryError> {
        if !project_path.join("recording-meta.json").is_file() {
            return Ok(());
        }
        #[cfg(windows)]
        if finishing::contains(project_path) {
            return Ok(());
        }
        RecoveryLock::acquire_for_open(project_path, true).map(drop)
    }

    pub fn remux_if_needed(project_path: &Path) -> Result<bool, RecoveryError> {
        Self::remux_with_preparing(project_path, None)
    }

    fn remux_with_preparing(
        project_path: &Path,
        preparing: Option<PreparingStudioJob>,
    ) -> Result<bool, RecoveryError> {
        if !project_path.is_dir() {
            return Ok(false);
        }
        #[cfg(windows)]
        if finishing::contains(project_path) {
            return Err(finishing::busy());
        }
        let _release = recording_lock::ReleaseWhenDone(project_path);
        let incomplete = {
            let _lock = RecoveryLock::acquire_for_open(project_path, false)?;
            let Ok(meta) = RecordingMeta::load_for_project(project_path) else {
                return Ok(false);
            };
            meta.studio_meta()
                .filter(|studio| Self::should_check_for_recovery(&studio.status()))
                .and_then(|_| Self::analyze_incomplete(project_path, &meta))
        };
        let Some(incomplete) = incomplete else {
            return Ok(false);
        };

        if !incomplete.is_audio_only() && !incomplete.has_recorded_picture() {
            return Ok(false);
        }

        // Unless a preparing editor was handed the originals, nothing reads
        // them once they are published, so the backup goes with the stop
        // instead of doubling the recording's size on disk for good -- unless
        // it holds a legacy omitted track, which publication leaves out and
        // only the backup keeps. A preparing job that declined (a stopped
        // config with markers, for one) never shares the lease, so the lease
        // can't retire the backup and this is the only path that does.
        let replaces_display = incomplete.is_audio_only()
            && incomplete.recoverable_segments.iter().any(|segment| {
                (segment.has_sound_without_picture()
                    || Self::audio_outlasts_standin(&incomplete, segment))
                    && project_path
                        .join(format!(
                            "content/segments/segment-{}/display.mp4",
                            segment.index
                        ))
                        .exists()
            });
        let keeps_no_omitted_track = !replaces_display
            && legacy_omitted_tracks(&incomplete.meta, project_path)
                .is_ok_and(|tracks| tracks.is_empty());
        let preparing_identity = preparing.as_ref().map(|job| job.identity().clone());
        let published_workspace = std::cell::RefCell::new(None);
        Self::finalize_with_publication_mode(
            &incomplete,
            RecoveryPurpose::Finalize,
            RecoveryStaging {
                copy: stage_recovery_input_with_durability,
                hardlinked: true,
            },
            |_, _| Ok(()),
            |project, workspace| {
                publish_recovery(project, workspace)?;
                *published_workspace.borrow_mut() = Some(workspace.to_path_buf());
                Ok(())
            },
            RecoveryLock::acquire,
            preparing,
        )?;
        let unread = keeps_no_omitted_track
            && !preparing_identity.is_some_and(|identity| identity.publication_succeeded());
        if unread && let Some(workspace) = published_workspace.into_inner() {
            let retired = RecoveryLock::acquire(project_path)
                .and_then(|_lock| retirement::retire_unread_originals(project_path, &workspace));
            if let Err(error) = retired {
                warn!(path = %workspace.display(), %error, "Original media backup retained");
            }
        }
        Ok(true)
    }

    pub fn find_incomplete(recordings_dir: &Path) -> Vec<IncompleteRecording> {
        let mut incomplete = Vec::new();

        let Ok(entries) = std::fs::read_dir(recordings_dir) else {
            return incomplete;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }

            if !path.join("recording-meta.json").exists() {
                continue;
            }
            #[cfg(windows)]
            if finishing::contains(&path) {
                continue;
            }

            if completed_without_pending_recovery(&path).unwrap_or(false) {
                continue;
            }
            let Ok(_lock) = RecoveryLock::acquire(&path) else {
                continue;
            };

            let Ok(meta) = RecordingMeta::load_for_project(&path) else {
                continue;
            };

            if let Some(studio_meta) = meta.studio_meta()
                && Self::should_check_for_recovery(&studio_meta.status())
            {
                match Self::analyze_incomplete(&path, &meta) {
                    Some(incomplete_recording) => {
                        incomplete.push(incomplete_recording);
                    }
                    None => {
                        Self::mark_unrecoverable(&path, &meta);
                    }
                }
            }
        }

        incomplete
    }

    fn should_check_for_recovery(status: &StudioRecordingStatus) -> bool {
        match status {
            StudioRecordingStatus::InProgress | StudioRecordingStatus::NeedsRemux => true,
            StudioRecordingStatus::Failed { .. } | StudioRecordingStatus::Complete => false,
        }
    }

    fn analyze_incomplete(
        project_path: &Path,
        meta: &RecordingMeta,
    ) -> Option<IncompleteRecording> {
        let content_dir = project_path.join("content");
        let segments_dir = content_dir.join("segments");

        if !segments_dir.exists() {
            debug!("No segments directory found at {:?}", segments_dir);
            return None;
        }

        let mut recoverable_segments = Vec::new();
        let mut total_duration = Duration::ZERO;

        let mut segment_dirs: Vec<_> = std::fs::read_dir(&segments_dir)
            .ok()?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .collect();

        segment_dirs.sort_by_key(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.strip_prefix("segment-")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(u32::MAX)
        });

        for segment_entry in &segment_dirs {
            let segment_path = segment_entry.path();

            let folder_name = segment_entry.file_name().to_string_lossy().to_string();
            let index: u32 = folder_name
                .strip_prefix("segment-")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);

            let display_info = Self::segment_track_fragments(&segment_path, "display", true);
            let display_fragments = display_info.fragments;
            let display_init_segment = display_info.init_segment;

            if display_fragments.is_empty() {
                match Self::sound_without_picture(meta, index, &segment_path) {
                    Some((segment, sound)) => {
                        total_duration += sound;
                        recoverable_segments.push(segment);
                    }
                    None => debug!(
                        "No display fragments found for segment {} at {:?}",
                        index, segment_path
                    ),
                }
                continue;
            }

            let camera_info = Self::segment_track_fragments(&segment_path, "camera", false);
            let camera_init_segment = camera_info.init_segment;
            let camera_fragments =
                (!camera_info.fragments.is_empty()).then_some(camera_info.fragments);

            let mic_fragments = Self::find_audio_fragments(&segment_path.join("audio-input"));
            let system_audio_fragments =
                Self::find_audio_fragments(&segment_path.join("system_audio"));

            if let Some(duration) = Self::estimate_fragments_duration(&display_fragments) {
                total_duration += duration;
            }

            let cursor_path = Self::probe_cursor(&segment_path.join("cursor.json"));

            recoverable_segments.push(RecoverableSegment {
                index,
                display_fragments,
                display_init_segment,
                camera_fragments,
                camera_init_segment,
                mic_fragments,
                system_audio_fragments,
                cursor_path,
            });
        }

        if recoverable_segments.is_empty() {
            finalization_info!("No fragmented segments found in {:?}", project_path);
            return None;
        }

        finalization_info!(
            "Found {} fragmented segments in {:?} with estimated duration {:?}",
            recoverable_segments.len(),
            project_path,
            total_duration
        );

        Some(IncompleteRecording {
            project_path: project_path.to_path_buf(),
            meta: meta.clone(),
            recoverable_segments,
            estimated_duration: total_duration,
        })
    }

    /// A segment with no readable display track that still holds sound, and
    /// how long that sound runs. Only tracks with sound in them are listed, so
    /// one that never wrote any does not fail the others.
    fn sound_without_picture(
        meta: &RecordingMeta,
        index: u32,
        segment_path: &Path,
    ) -> Option<(RecoverableSegment, Duration)> {
        let sound = |track: &str| {
            Self::find_audio_fragments(&segment_path.join(track))
                .filter(|fragments| Self::estimate_fragments_duration(fragments).is_some())
        };
        let mic = sound("audio-input");
        let system_audio = sound("system_audio");
        let span = Self::sound_span(
            meta,
            segment_path,
            index,
            mic.as_deref(),
            system_audio.as_deref(),
        )
        .filter(|span| {
            *span >= MIN_SOUND_WITHOUT_PICTURE
                || meta
                    .studio_meta()
                    .is_some_and(StudioRecordingMeta::is_audio_only)
        })?;
        let camera = Self::segment_track_fragments(segment_path, "camera", false);
        Some((
            RecoverableSegment {
                index,
                display_fragments: Vec::new(),
                display_init_segment: None,
                camera_fragments: (!camera.fragments.is_empty()).then_some(camera.fragments),
                camera_init_segment: camera.init_segment,
                mic_fragments: mic,
                system_audio_fragments: system_audio,
                cursor_path: Self::probe_cursor(&segment_path.join("cursor.json")),
            },
            span,
        ))
    }

    /// When a segment's microphone and system audio started, read where
    /// [`Self::build_recovered_meta`] reads them.
    fn recorded_sound_starts(
        meta: &RecordingMeta,
        segment_dir: &Path,
        index: u32,
    ) -> [Option<f64>; 2] {
        let original = match meta.studio_meta() {
            Some(StudioRecordingMeta::MultipleSegments { inner }) => {
                inner.segments.get(index as usize)
            }
            _ => None,
        };
        let persisted = persisted_start_times(segment_dir);
        [
            original
                .and_then(|original| original.mic.as_ref())
                .and_then(|mic| mic.start_time)
                .or(persisted.and_then(|times| times.mic)),
            original
                .and_then(|original| original.system_audio.as_ref())
                .and_then(|audio| audio.start_time)
                .or(persisted.and_then(|times| times.system_audio)),
        ]
        .map(|start| start.filter(|start| start.is_finite()))
    }

    /// The earliest recorded start among the sound tracks a segment kept.
    fn earliest_sound_start(starts: [Option<f64>; 2], kept: [bool; 2]) -> Option<f64> {
        starts
            .into_iter()
            .zip(kept)
            .filter_map(|(start, kept)| start.filter(|_| kept))
            .min_by(f64::total_cmp)
    }

    /// How long a segment's sound runs, from its earliest start to its latest
    /// end. A stand-in has no picture clock of its own, so it takes the
    /// sound's: it starts with the first sound and ends with the last. The
    /// start the lost picture recorded plays no part, so sound from before it
    /// stays inside the recovered recording.
    fn sound_span(
        meta: &RecordingMeta,
        segment_dir: &Path,
        index: u32,
        mic: Option<&[PathBuf]>,
        system_audio: Option<&[PathBuf]>,
    ) -> Option<Duration> {
        let starts = Self::recorded_sound_starts(meta, segment_dir, index);
        let earliest = Self::earliest_sound_start(starts, [mic.is_some(), system_audio.is_some()]);
        [mic, system_audio]
            .into_iter()
            .zip(starts)
            .filter_map(|(fragments, start)| {
                let duration = Self::estimate_fragments_duration(fragments?)?;
                let lead = earliest
                    .zip(start)
                    .map_or(0.0, |(earliest, start)| start - earliest);
                Duration::try_from_secs_f64(lead + duration.as_secs_f64()).ok()
            })
            .max()
    }

    /// Gives every staged segment that kept sound but no picture a stand-in
    /// and returns the segments it did that for, their inputs validated.
    /// Beside a segment that kept picture, one that cannot be given a stand-in
    /// is left out, as every such segment was before there were stand-ins.
    /// With no recorded picture anywhere, its failure is the recovery's.
    fn stand_in_for_missing_pictures(
        recording: &mut IncompleteRecording,
        video_validation: VideoValidation,
        restore: &mut dyn FnMut(u32) -> Result<(), RecoveryError>,
    ) -> Result<Vec<u32>, RecoveryError> {
        let audio_only = recording.is_audio_only();
        let picture_recorded = !audio_only && recording.has_recorded_picture();
        let mut stand_ins = Vec::new();
        for mut segment in std::mem::take(&mut recording.recoverable_segments) {
            if segment.has_sound_without_picture()
                || (audio_only && Self::audio_outlasts_standin(recording, &segment))
            {
                match Self::stand_in_for_missing_picture(
                    &recording.project_path,
                    &recording.meta,
                    &mut segment,
                    video_validation,
                ) {
                    Ok(()) => stand_ins.push(segment.index),
                    Err(error) if picture_recorded => {
                        Self::leave_out_stand_in(segment.index, &error, restore)?;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            recording.recoverable_segments.push(segment);
        }
        Ok(stand_ins)
    }

    /// A segment that is left out is published as the recording left it, so
    /// whatever a stand-in changed in its staged copy is taken back first.
    fn leave_out_stand_in(
        index: u32,
        error: &RecoveryError,
        restore: &mut dyn FnMut(u32) -> Result<(), RecoveryError>,
    ) -> Result<(), RecoveryError> {
        warn!(
            segment = index,
            %error,
            "Leaving out a segment that kept only sound: it could not be recovered over a stand-in picture"
        );
        restore(index)
    }

    /// Gives a staged segment that kept sound but no picture a black display
    /// track spanning that sound. The stand-in takes the place of whatever the
    /// recording left of its own display track: that is published once, in
    /// the recovery backup, which nothing removes after a salvage.
    fn stand_in_for_missing_picture(
        project: &Path,
        meta: &RecordingMeta,
        segment: &mut RecoverableSegment,
        video_validation: VideoValidation,
    ) -> Result<(), RecoveryError> {
        let segment_dir = project.join(format!("content/segments/segment-{}", segment.index));
        let span = Self::sound_span(
            meta,
            &segment_dir,
            segment.index,
            segment.mic_fragments.as_deref(),
            segment.system_audio_fragments.as_deref(),
        )
        .ok_or(RecoveryError::NoRecoverableSegments)?;
        let scratch = segment_dir.join(STAND_IN_SCRATCH_DIR);
        create_private_recovery_dir(&scratch)?;
        let stand_in = scratch.join("display.mp4");
        let made = (|| -> Result<(), RecoveryError> {
            crate::sources::standin_for_span(&stand_in, span)
                .map_err(|error| RecoveryError::Validation(error.to_string()))?;
            Self::validate_required_video(&stand_in, "display", video_validation)?;
            segment.display_fragments = vec![stand_in.clone()];
            Self::validate_staged_segment(project, segment, video_validation)?;
            let display = segment_dir.join("display.mp4");
            rename_recovery_path(&stand_in, &display)?;
            segment.display_fragments = vec![display];
            Self::start_display_with_sound(meta, &segment_dir, segment)
        })();
        if made.is_err() {
            segment.display_fragments.clear();
        }
        if let Err(error) = std::fs::remove_dir_all(&scratch) {
            warn!(path = %scratch.display(), %error, "Could not remove the stand-in scratch directory");
        }
        made
    }

    /// The start times the recorder left beside a segment say when its lost
    /// picture started. A stand-in starts with the sound instead, so the
    /// staged copy is made to say what the recovered metadata will.
    fn start_display_with_sound(
        meta: &RecordingMeta,
        segment_dir: &Path,
        segment: &RecoverableSegment,
    ) -> Result<(), RecoveryError> {
        let Some(mut times) = persisted_start_times(segment_dir) else {
            return Ok(());
        };
        let Some(start) = Self::earliest_sound_start(
            Self::recorded_sound_starts(meta, segment_dir, segment.index),
            [
                segment.mic_fragments.is_some(),
                segment.system_audio_fragments.is_some(),
            ],
        ) else {
            return Ok(());
        };
        if times.display.to_bits() == start.to_bits() {
            return Ok(());
        }
        times.display = start;
        std::fs::write(
            segment_dir.join(SEGMENT_START_TIMES_FILE),
            serde_json::to_vec(&times)?,
        )?;
        Ok(())
    }

    fn audio_outlasts_standin(
        recording: &IncompleteRecording,
        segment: &RecoverableSegment,
    ) -> bool {
        let directory = recording
            .project_path
            .join(format!("content/segments/segment-{}", segment.index));
        let display = directory.join("display.mp4");
        if segment.display_fragments.as_slice() != [display.as_path()] {
            return false;
        }
        let audio = Self::sound_span(
            &recording.meta,
            &directory,
            segment.index,
            segment.mic_fragments.as_deref(),
            segment.system_audio_fragments.as_deref(),
        );
        audio
            .zip(get_media_duration(&display))
            .is_some_and(|(audio, video)| {
                audio.saturating_sub(video)
                    > Duration::from_secs(1) / cap_project::AUDIO_ONLY_CANVAS_FPS
            })
    }

    fn find_studio_fragments_with_init(dir: &Path) -> FragmentsInfo {
        let mut info = Self::find_complete_fragments_with_init(dir);
        let Some(init) = info.init_segment.clone().or_else(|| {
            let path = dir.join("init.mp4");
            path.is_file().then_some(path)
        }) else {
            return info;
        };
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let Some(final_name) = name.strip_suffix(".tmp") else {
                    continue;
                };
                if Self::m4s_fragment_index(&dir.join(final_name)).is_none()
                    || dir.join(final_name).exists()
                    || !entry.file_type().is_ok_and(|kind| kind.is_file())
                {
                    continue;
                }
                // A malformed or empty tail has nothing to recover. Any other
                // read error keeps the fragment listed: staged finalization
                // refuses to publish a recording with a pending `.tmp`, so
                // the recording stays retryable instead of losing it.
                match read_fragment_prefix(&init, &path) {
                    Ok(_) => info.fragments.push(path),
                    Err(error)
                        if !matches!(
                            error.kind(),
                            std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof
                        ) =>
                    {
                        warn!(path = %path.display(), %error, "Fragment prefix unreadable; keeping it for a retry");
                        info.fragments.push(path);
                    }
                    Err(_) => {}
                }
            }
        }
        info.fragments.sort_by_key(|path| {
            let path = if path.extension().is_some_and(|extension| extension == "tmp") {
                path.with_extension("")
            } else {
                path.clone()
            };
            Self::m4s_fragment_index(&path)
        });
        info.init_segment = Some(init);
        info
    }

    fn find_complete_fragments(dir: &Path) -> Vec<PathBuf> {
        Self::find_complete_fragments_with_init(dir).fragments
    }

    fn find_complete_fragments_with_init(dir: &Path) -> FragmentsInfo {
        use crate::fragmentation::CURRENT_MANIFEST_VERSION;

        let manifest_path = dir.join("manifest.json");
        let mut manifest_init_segment = None;

        if manifest_path.exists()
            && let Ok(content) = std::fs::read_to_string(&manifest_path)
            && let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&content)
        {
            let manifest_version = manifest
                .get("version")
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as u32;

            let manifest_type = manifest
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("fragments");

            let max_supported_version = if manifest_type == "m4s_segments" {
                5
            } else {
                CURRENT_MANIFEST_VERSION
            };

            if manifest_version > max_supported_version {
                warn!(
                    "Manifest version {} is newer than supported {} for type {}",
                    manifest_version, max_supported_version, manifest_type
                );
            }

            let init_segment = manifest
                .get("init_segment")
                .and_then(|i| i.as_str())
                .and_then(|name| recovery_child_path(dir, name))
                .filter(|p| p.exists());
            manifest_init_segment = init_segment.clone();

            let entries = if manifest_type == "m4s_segments" {
                manifest.get("segments").and_then(|s| s.as_array())
            } else {
                manifest.get("fragments").and_then(|f| f.as_array())
            };

            if let Some(entries) = entries {
                let expected_file_size = |f: &serde_json::Value| -> Option<u64> {
                    f.get("file_size").and_then(|s| s.as_u64())
                };

                let mut result: Vec<PathBuf> = entries
                    .iter()
                    .filter(|f| {
                        f.get("is_complete")
                            .and_then(|c| c.as_bool())
                            .unwrap_or(false)
                    })
                    .filter_map(|f| {
                        let path_str = f.get("path").and_then(|p| p.as_str())?;
                        let path = recovery_child_path(dir, path_str)?;
                        if !path.exists() {
                            return None;
                        }

                        if let Some(expected_size) = expected_file_size(f)
                            && let Ok(metadata) = std::fs::metadata(&path)
                            && metadata.len() != expected_size
                        {
                            warn!(
                                "Fragment {} size mismatch: expected {}, got {}",
                                path.display(),
                                expected_size,
                                metadata.len()
                            );
                            return None;
                        }

                        if path
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("m4s"))
                            && !Self::is_m4s_complete(&path)
                        {
                            warn!("Fragment {} has an incomplete M4S tail", path.display());
                            return None;
                        }

                        if Self::is_video_file(&path) {
                            if init_segment.is_some() {
                                Some(path)
                            } else {
                                match probe_video_can_decode(&path) {
                                    Ok(true) => Some(path),
                                    Ok(false) => {
                                        warn!(
                                            "Fragment {} has no decodable frames",
                                            path.display()
                                        );
                                        None
                                    }
                                    Err(e) => {
                                        warn!(
                                            "Fragment {} validation failed: {}",
                                            path.display(),
                                            e
                                        );
                                        None
                                    }
                                }
                            }
                        } else if probe_media_valid(&path) {
                            Some(path)
                        } else {
                            warn!("Fragment {} is not valid media", path.display());
                            None
                        }
                    })
                    .collect();

                if manifest_type == "m4s_segments" && init_segment.is_some() {
                    let listed: std::collections::HashSet<_> = entries
                        .iter()
                        .filter(|entry| {
                            entry
                                .get("is_complete")
                                .and_then(|complete| complete.as_bool())
                                .unwrap_or(false)
                        })
                        .filter_map(|entry| entry.get("path").and_then(|path| path.as_str()))
                        .filter_map(|path| recovery_child_path(dir, path))
                        .collect();
                    result.extend(Self::probe_m4s_fragments_with_init(dir).into_iter().filter(
                        |path| {
                            !listed.contains(path)
                                && Self::m4s_fragment_index(path).is_some()
                                && path
                                    .symlink_metadata()
                                    .is_ok_and(|metadata| metadata.is_file())
                        },
                    ));
                    result.sort_by(|a, b| {
                        Self::m4s_fragment_index(a)
                            .cmp(&Self::m4s_fragment_index(b))
                            .then_with(|| a.cmp(b))
                    });
                }

                if !result.is_empty() {
                    return FragmentsInfo {
                        fragments: result,
                        init_segment,
                    };
                }
            }
        }

        if let Some(init_segment) = manifest_init_segment.or_else(|| {
            let path = dir.join("init.mp4");
            path.is_file().then_some(path)
        }) {
            let fragments = Self::probe_m4s_fragments_with_init(dir);
            if !fragments.is_empty() {
                return FragmentsInfo {
                    fragments,
                    init_segment: Some(init_segment),
                };
            }
        }

        FragmentsInfo {
            fragments: Self::probe_fragments_in_dir(dir),
            init_segment: None,
        }
    }

    /// One track of a segment directory: its fragments, else the single-file
    /// fallback, else (when `respawn` is set) the first respawned muxer
    /// directory holding fragments. Shared by segment collection and by
    /// recovery validation so neither can disagree about what a segment holds.
    fn segment_track_fragments(segment_path: &Path, track: &str, respawn: bool) -> FragmentsInfo {
        let dir = segment_path.join(track);
        let info = Self::find_studio_fragments_with_init(&dir);
        if !info.fragments.is_empty() {
            return info;
        }

        if let Some(file) = Self::probe_single_file(&segment_path.join(format!("{track}.mp4"))) {
            return FragmentsInfo {
                fragments: vec![file],
                init_segment: None,
            };
        }

        if respawn
            && let Some(info) = Self::respawn_directories(&dir)
                .into_iter()
                .map(|(_, directory)| Self::find_studio_fragments_with_init(&directory))
                .find(|info| !info.fragments.is_empty())
        {
            return info;
        }

        FragmentsInfo {
            fragments: Vec::new(),
            init_segment: None,
        }
    }

    /// Whether a segment directory holds any recoverable media at all.
    ///
    /// A directory with nothing in it is the residue of a resume that failed
    /// before it wrote a frame, and recovery can ignore it. One holding any
    /// track at all is a real inconsistency: skipping it would leave that
    /// footage out of the recovered recording, so it has to be surfaced rather
    /// than waved through.
    fn segment_holds_recoverable_media(segment_path: &Path) -> bool {
        ["display", "camera"].iter().any(|track| {
            !Self::segment_track_fragments(segment_path, track, true)
                .fragments
                .is_empty()
        }) || ["audio-input", "system_audio"]
            .iter()
            .any(|track| Self::find_audio_fragments(&segment_path.join(track)).is_some())
    }

    fn respawn_directories(dir: &Path) -> Vec<(u32, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };

        let mut respawn_dirs: Vec<(u32, PathBuf)> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let n: u32 = name.strip_prefix("respawn-")?.parse().ok()?;
                Some((n, e.path()))
            })
            .collect();

        respawn_dirs.sort_by_key(|(n, _)| *n);
        respawn_dirs
    }

    fn collect_respawn_groups(
        dir: &Path,
        health_tx: Option<&HealthSender>,
        recover_complete_prefixes: bool,
    ) -> Vec<(u32, PathBuf, Vec<PathBuf>)> {
        let mut groups = Vec::new();
        for (n, respawn_dir) in Self::respawn_directories(dir) {
            let init_path = respawn_dir.join("init.mp4");
            if !init_path.exists() {
                debug!(
                    "respawn-{} at {} missing init.mp4",
                    n,
                    respawn_dir.display()
                );
                continue;
            }

            if recover_complete_prefixes {
                Self::rescue_pending_tmp_fragments(&respawn_dir, health_tx, true);
            }

            let Ok(dir_entries) = std::fs::read_dir(&respawn_dir) else {
                debug!(
                    "respawn-{} at {} could not be read",
                    n,
                    respawn_dir.display()
                );
                continue;
            };

            let mut indexed: Vec<(u32, PathBuf)> = dir_entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter_map(|p| {
                    let name = p.file_name()?.to_str()?;
                    let idx: u32 = name
                        .strip_prefix("segment_")
                        .and_then(|s| s.strip_suffix(".m4s"))
                        .and_then(|s| s.parse().ok())?;
                    if !Self::is_m4s_complete(&p) {
                        debug!("Skipping incomplete respawn fragment {}", p.display());
                        return None;
                    }
                    Some((idx, p))
                })
                .collect();

            if indexed.is_empty() {
                debug!(
                    "respawn-{} at {} has no segment_*.m4s fragments",
                    n,
                    respawn_dir.display()
                );
                continue;
            }

            indexed.sort_by_key(|(idx, _)| *idx);

            finalization_info!(
                "Including {} fragments from respawn-{} at {}",
                indexed.len(),
                n,
                respawn_dir.display()
            );

            let fragments: Vec<PathBuf> = indexed.into_iter().map(|(_, p)| p).collect();
            groups.push((n, init_path, fragments));
        }

        groups
    }

    fn rescue_pending_tmp_fragments(
        dir: &Path,
        health_tx: Option<&HealthSender>,
        recover_complete_prefixes: bool,
    ) {
        Self::rescue_pending_tmp_fragments_with_copy(
            dir,
            health_tx,
            recover_complete_prefixes,
            Self::copy_recovered_prefix,
        );
    }

    /// The pending `segment_*.m4s.tmp` files the rescue goes on to inspect.
    /// Torn-tail validation shares it so both agree on which pending
    /// fragments can still become media.
    fn pending_fragment_to_rescue(
        dir: &Path,
        path: &Path,
        recover_complete_prefixes: bool,
    ) -> Option<PendingFragment> {
        let name = path.file_name()?.to_str()?;
        if !name.starts_with("segment_") || !name.ends_with(".m4s.tmp") {
            return None;
        }
        let length = std::fs::metadata(path).ok()?.len();
        if length < MIN_VALID_TMP_SIZE {
            return None;
        }
        let corrupt_marker = dir.join(format!("{name}.corrupt"));
        if corrupt_marker.exists()
            && (!recover_complete_prefixes
                || std::fs::read_to_string(&corrupt_marker).ok().as_deref()
                    != Some("truncated_fragment"))
        {
            return None;
        }
        let final_path = dir.join(name.trim_end_matches(".tmp"));
        if final_path.exists() {
            return None;
        }
        Some(PendingFragment {
            final_path,
            corrupt_marker,
            length,
        })
    }

    fn rescue_pending_tmp_fragments_with_copy(
        dir: &Path,
        health_tx: Option<&HealthSender>,
        recover_complete_prefixes: bool,
        copy: impl Fn(&Path, &Path, u64) -> std::io::Result<()>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(PendingFragment {
                final_path,
                corrupt_marker,
                length,
            }) = Self::pending_fragment_to_rescue(dir, &path, recover_complete_prefixes)
            else {
                continue;
            };
            if recover_complete_prefixes && dir.join("init.mp4").is_file() {
                match read_fragment_prefix(&dir.join("init.mp4"), &path) {
                    Ok(prefix) => match copy(&path, &final_path, prefix.length) {
                        Ok(()) => {
                            finalization_info!(
                                "Recovered complete fragment prefix from {}",
                                path.display()
                            );
                        }
                        Err(error) => {
                            warn!(path = %path.display(), %error, "Could not copy recoverable fragment prefix");
                        }
                    },
                    Err(error) => {
                        if error.kind() == std::io::ErrorKind::InvalidData {
                            let _ = std::fs::write(&corrupt_marker, "truncated_fragment");
                        }
                        warn!(path = %path.display(), %error, "Cannot recover fragment prefix");
                        if let Some(health_tx) = health_tx {
                            emit_health(
                                health_tx,
                                PipelineHealthEvent::RecoveryFragmentCorrupt {
                                    path: path.display().to_string(),
                                    reason: error.to_string(),
                                },
                            );
                        }
                    }
                }
                continue;
            }
            match tail_is_complete(&path) {
                Ok(true) => {}
                Ok(false) => {
                    let reason = "truncated_fragment".to_string();
                    warn!("Refusing to rescue truncated fragment {}", path.display());
                    if let Some(health_tx) = health_tx {
                        emit_health(
                            health_tx,
                            PipelineHealthEvent::RecoveryFragmentCorrupt {
                                path: path.display().to_string(),
                                reason: reason.clone(),
                            },
                        );
                    }
                    let _ = std::fs::write(&corrupt_marker, &reason);
                    continue;
                }
                Err(error) => {
                    let reason = error.to_string();
                    warn!(
                        "Failed to inspect in-progress tmp fragment {}: {}",
                        path.display(),
                        error
                    );
                    if let Some(health_tx) = health_tx {
                        emit_health(
                            health_tx,
                            PipelineHealthEvent::RecoveryFragmentCorrupt {
                                path: path.display().to_string(),
                                reason: reason.clone(),
                            },
                        );
                    }
                    let _ = std::fs::write(&corrupt_marker, reason);
                    continue;
                }
            }
            match std::fs::rename(&path, &final_path) {
                Ok(()) => {
                    finalization_info!(
                        "Rescued in-progress tmp fragment: {} -> {} ({} bytes)",
                        path.display(),
                        final_path.display(),
                        length
                    );
                }
                Err(e) => {
                    debug!("Failed to rescue tmp fragment {}: {}", path.display(), e);
                }
            }
        }
    }

    fn copy_recovered_prefix(
        source: &Path,
        destination: &Path,
        length: u64,
    ) -> std::io::Result<()> {
        use std::io::Read;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos();
        let temporary =
            destination.with_extension(format!("recovery-{}-{nonce}", std::process::id()));
        let result = (|| {
            let source = std::fs::File::open(source)?;
            let mut output = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary)?;
            if std::io::copy(&mut source.take(length), &mut output)? != length {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "Fragment changed during recovery",
                ));
            }
            output.sync_all()?;
            drop(output);
            prefix::publish(&temporary, destination)
        })();
        let _ = std::fs::remove_file(&temporary);
        result
    }

    fn is_video_file(path: &Path) -> bool {
        path.extension()
            .map(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("m4s"))
            .unwrap_or(false)
    }

    fn probe_fragments_in_dir(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };

        let mut fragments: Vec<_> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase());
                match ext.as_deref() {
                    Some("m4s") if !Self::is_m4s_complete(p) => false,
                    Some("mp4") | Some("m4s") => match probe_video_can_decode(p) {
                        Ok(true) => true,
                        Ok(false) => {
                            debug!("Skipping {} - no decodable frames", p.display());
                            false
                        }
                        Err(e) => {
                            debug!("Skipping {} - validation failed: {}", p.display(), e);
                            false
                        }
                    },
                    Some("m4a") | Some("ogg") => probe_media_valid(p),
                    _ => false,
                }
            })
            .collect();

        cap_enc_ffmpeg::fragment_order::sort_fragment_paths(&mut fragments);
        fragments
    }

    fn probe_m4s_fragments_with_init(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };

        let mut fragments: Vec<_> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| Self::is_m4s_complete(p))
            .collect();

        fragments.sort_by(|a, b| {
            Self::m4s_fragment_index(a)
                .cmp(&Self::m4s_fragment_index(b))
                .then_with(|| a.cmp(b))
        });
        fragments
    }

    pub fn is_m4s_complete(path: &Path) -> bool {
        const MIN_VALID_FRAGMENT_SIZE: u64 = 100;

        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("m4s"))
            && std::fs::symlink_metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.len() >= MIN_VALID_FRAGMENT_SIZE
            })
            && tail_is_complete(path).unwrap_or(false)
    }

    fn m4s_fragment_index(path: &Path) -> Option<u64> {
        path.file_name()?
            .to_str()?
            .strip_prefix("segment_")?
            .strip_suffix(".m4s")?
            .parse()
            .ok()
    }

    fn probe_single_file(path: &Path) -> Option<PathBuf> {
        if !path.exists() {
            return None;
        }

        if Self::is_video_file(path) {
            match probe_video_can_decode(path) {
                Ok(true) => Some(path.to_path_buf()),
                Ok(false) => {
                    debug!("Single file {} has no decodable frames", path.display());
                    None
                }
                Err(e) => {
                    debug!("Single file {} validation failed: {}", path.display(), e);
                    None
                }
            }
        } else if probe_media_valid(path) {
            Some(path.to_path_buf())
        } else {
            None
        }
    }

    fn find_audio_fragments(base_path: &Path) -> Option<Vec<PathBuf>> {
        let dir_fragments = Self::find_complete_fragments(base_path);
        if !dir_fragments.is_empty() {
            return Some(dir_fragments);
        }

        let ogg_path = base_path.with_extension("ogg");
        if let Some(p) = Self::probe_single_file(&ogg_path) {
            return Some(vec![p]);
        }

        let m4a_path = base_path.with_extension("m4a");
        if let Some(p) = Self::probe_single_file(&m4a_path) {
            return Some(vec![p]);
        }

        let mp3_path = base_path.with_extension("mp3");
        Self::probe_single_file(&mp3_path).map(|p| vec![p])
    }

    fn probe_cursor(path: &Path) -> Option<PathBuf> {
        if path.exists() {
            Some(path.to_path_buf())
        } else {
            None
        }
    }

    fn estimate_fragments_duration(fragments: &[PathBuf]) -> Option<Duration> {
        let mut total = Duration::ZERO;

        for fragment in fragments {
            let prefix_duration = fragment
                .extension()
                .is_some_and(|extension| extension == "tmp")
                .then(|| {
                    read_fragment_prefix(&fragment.with_file_name("init.mp4"), fragment)
                        .ok()
                        .map(|prefix| prefix.duration)
                })
                .flatten();
            if let Some(duration) = prefix_duration.or_else(|| get_media_duration(fragment)) {
                total += duration;
            }
        }

        if total.is_zero() { None } else { Some(total) }
    }

    /// Reads the display media duration the recorder persisted into the
    /// project's default timeline, used to cross-check the remuxed container.
    fn expected_display_duration_from_config(
        project_path: &Path,
        segment_index: u32,
    ) -> Option<std::time::Duration> {
        let config = std::fs::read_to_string(project_path.join("project-config.json")).ok()?;
        let value: serde_json::Value = serde_json::from_str(&config).ok()?;
        let segments = value.get("timeline")?.get("segments")?.as_array()?;
        let segment = segments.iter().find(|s| {
            s.get("recordingSegment")
                .and_then(serde_json::Value::as_u64)
                == Some(u64::from(segment_index))
        })?;
        let end = segment.get("end")?.as_f64()?;
        let start = segment
            .get("start")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        (end > start && end.is_finite()).then(|| std::time::Duration::from_secs_f64(end - start))
    }

    pub fn recover(recording: &IncompleteRecording) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_purpose(recording, RecoveryPurpose::Recover)
    }

    /// Recovers every track that holds media, up to where the recording was
    /// interrupted, even when a requested track failed or a whole segment never
    /// wrote any media. Only the user asks for this: the originals stay in the
    /// recovery backup, and the failure evidence moves to
    /// [`RECOVERED_DIAGNOSTICS_FILE`] so the recovered project opens.
    pub fn salvage(recording: &IncompleteRecording) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_purpose(recording, RecoveryPurpose::Salvage)
    }

    /// Salvage for callers that require recorded picture in video mode.
    pub fn salvage_recorded_picture(
        recording: &IncompleteRecording,
    ) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_purpose(recording, RecoveryPurpose::SalvagePicture)
    }

    pub fn finalize(recording: &IncompleteRecording) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_purpose(recording, RecoveryPurpose::Finalize)
    }

    pub fn finalize_with_preparing(
        recording: &IncompleteRecording,
        job: PreparingStudioJob,
    ) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_publication_mode(
            recording,
            RecoveryPurpose::Finalize,
            RecoveryStaging {
                copy: stage_recovery_input_with_durability,
                hardlinked: true,
            },
            |_, _| Ok(()),
            publish_recovery,
            RecoveryLock::acquire,
            Some(job),
        )
    }

    pub fn finalize_with_relocatable_source(
        recording: &IncompleteRecording,
        source: &RelocatableSource,
    ) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_publication_mode(
            recording,
            RecoveryPurpose::Finalize,
            RecoveryStaging {
                copy: stage_recovery_input_with_durability,
                hardlinked: true,
            },
            |_, _| Ok(()),
            |project, workspace| publish_recovery_with_source(project, workspace, source),
            RecoveryLock::acquire_for_preparing_preview,
            None,
        )
    }

    fn finalize_with_purpose(
        recording: &IncompleteRecording,
        purpose: RecoveryPurpose,
    ) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_publication_mode(
            recording,
            purpose,
            RecoveryStaging {
                copy: stage_recovery_input_with_durability,
                hardlinked: true,
            },
            |_, _| Ok(()),
            publish_recovery,
            RecoveryLock::acquire,
            None,
        )
    }

    #[cfg(test)]
    fn finalize_with_operations(
        recording: &IncompleteRecording,
        purpose: RecoveryPurpose,
        copy_input: impl FnMut(&Path, &Path, RecoveryCopyDurability) -> Result<(), RecoveryError>,
        before_source_check: impl FnOnce(&Path, &Path) -> Result<(), RecoveryError>,
    ) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_publication(
            recording,
            purpose,
            copy_input,
            before_source_check,
            publish_recovery,
            RecoveryLock::acquire,
            None,
        )
    }

    #[cfg(test)]
    fn finalize_with_publication(
        recording: &IncompleteRecording,
        purpose: RecoveryPurpose,
        copy_input: impl FnMut(&Path, &Path, RecoveryCopyDurability) -> Result<(), RecoveryError>,
        before_source_check: impl FnOnce(&Path, &Path) -> Result<(), RecoveryError>,
        publish: impl FnOnce(&Path, &Path) -> Result<(), RecoveryError>,
        acquire: impl FnOnce(&Path) -> Result<RecoveryLock, RecoveryError>,
        preparing: Option<PreparingStudioJob>,
    ) -> Result<RecoveredRecording, RecoveryError> {
        Self::finalize_with_publication_mode(
            recording,
            purpose,
            RecoveryStaging {
                copy: copy_input,
                hardlinked: false,
            },
            before_source_check,
            publish,
            acquire,
            preparing,
        )
    }

    fn finalize_with_publication_mode(
        recording: &IncompleteRecording,
        purpose: RecoveryPurpose,
        mut staging: RecoveryStaging<
            impl FnMut(&Path, &Path, RecoveryCopyDurability) -> Result<(), RecoveryError>,
        >,
        before_source_check: impl FnOnce(&Path, &Path) -> Result<(), RecoveryError>,
        publish: impl FnOnce(&Path, &Path) -> Result<(), RecoveryError>,
        acquire: impl FnOnce(&Path) -> Result<RecoveryLock, RecoveryError>,
        preparing: Option<PreparingStudioJob>,
    ) -> Result<RecoveredRecording, RecoveryError> {
        let hardlinked_staging = staging.hardlinked;
        let started = Instant::now();
        #[cfg(windows)]
        if finishing::contains(&recording.project_path) {
            return Err(finishing::busy());
        }
        if purpose.keeps_failed_tracks_out() {
            Self::require_no_track_failure(&recording.project_path)?;
        }
        let project = &recording.project_path;
        let lock = HeldRecoveryLock::new(acquire(project)?, preparing.is_some());
        let mut retired_diagnostics = if purpose.keeps_failed_tracks_out() {
            RetiredDiagnostics::default()
        } else {
            RetiredDiagnostics::retire(project)?
        };
        let mut preparing = preparing;
        let before = recovery_snapshot(project)?;
        debug!(
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Studio finalization source snapshot ready"
        );
        let current = RecordingMeta::load_for_project(project)
            .map_err(|error| RecoveryError::Validation(error.to_string()))?;
        if serde_json::to_value(&current)? != serde_json::to_value(&recording.meta)? {
            return Err(RecoveryError::Validation(
                "Recording metadata changed".into(),
            ));
        }
        let status = current.studio_meta().map(|studio| studio.status());
        let requested_validation = purpose.video_validation(status.clone());
        let deep_audit = deep_audit_replaces_full_validation(
            purpose,
            status,
            requested_validation,
            recording_media_bytes(recording),
        );
        let video_validation = if deep_audit {
            VideoValidation::Bounded
        } else {
            requested_validation
        };
        let staging_durability = match video_validation {
            VideoValidation::Full => RecoveryCopyDurability::Durable,
            VideoValidation::Bounded => RecoveryCopyDurability::Deferred,
        };
        Self::require_recoverable_tracks_for(recording, purpose)?;
        let preparing_source = prepare_studio_source(recording, preparing.as_mut(), &lock);
        let workspace = project.join(format!(".recovery-{}", uuid::Uuid::new_v4()));
        create_private_recovery_dir(&workspace)?;
        let staged = workspace.join("staged");
        create_private_recovery_dir(&staged)?;
        let prepared = (|| {
            let copying = Instant::now();
            for name in RECOVERY_INPUTS {
                let source = project.join(name);
                if source.try_exists()? {
                    (staging.copy)(&source, &staged.join(name), staging_durability)?;
                }
            }
            debug!(
                elapsed_ms = copying.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization staging copy ready"
            );
            let checking = Instant::now();
            let staged_unchanged = if hardlinked_staging {
                recovery_staged_matches_before(&staged, &before)?
            } else {
                recovery_snapshots_same_content(&recovery_snapshot(&staged)?, &before)
            };
            // Clean finalization mutates only staged bytes and rechecks originals before publication.
            if !staged_unchanged
                || (video_validation == VideoValidation::Full
                    && recovery_snapshot(project)? != before)
            {
                return Err(RecoveryError::Validation(
                    "Recording changed while copying".into(),
                ));
            }
            debug!(
                elapsed_ms = checking.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization staging snapshot ready"
            );
            let staged_meta = RecordingMeta::load_for_project(&staged)
                .map_err(|error| RecoveryError::Validation(error.to_string()))?;
            for (index, track) in legacy_omitted_tracks(&staged_meta, &staged)? {
                let segment = staged.join(format!("content/segments/segment-{index}"));
                for suffix in ["", ".mp4", ".m4a", ".ogg", ".mp3"] {
                    let path = segment.join(format!("{track}{suffix}"));
                    let metadata = match path.symlink_metadata() {
                        Ok(metadata) => metadata,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error.into()),
                    };
                    reject_recovery_link(&metadata)?;
                    if metadata.is_dir() {
                        std::fs::remove_dir_all(&path)?;
                    } else {
                        std::fs::remove_file(&path)?;
                    }
                }
            }
            validate_recovery_manifests(&staged.join("content"), true)?;
            let segments = staged.join("content/segments");
            for entry in std::fs::read_dir(segments)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    for track in ["display", "camera"] {
                        let directory = entry.path().join(track);
                        Self::rescue_pending_tmp_fragments(&directory, None, true);
                        for (_, respawn) in Self::respawn_directories(&directory) {
                            Self::rescue_pending_tmp_fragments(&respawn, None, true);
                        }
                    }
                }
            }
            let analyzing = Instant::now();
            let mut staged_recording = Self::analyze_incomplete(&staged, &staged_meta)
                .ok_or(RecoveryError::NoRecoverableSegments)?;
            let mut restore_segment = |index: u32| -> Result<(), RecoveryError> {
                let segment = format!("content/segments/segment-{index}");
                std::fs::remove_dir_all(staged.join(&segment))?;
                (staging.copy)(
                    &project.join(&segment),
                    &staged.join(&segment),
                    staging_durability,
                )
            };
            let mut stand_ins = if purpose.stands_in_for_missing_picture(&staged_recording) {
                Self::stand_in_for_missing_pictures(
                    &mut staged_recording,
                    video_validation,
                    &mut restore_segment,
                )?
            } else {
                staged_recording
                    .recoverable_segments
                    .retain(|segment| !segment.has_sound_without_picture());
                Vec::new()
            };
            if staged_recording.recoverable_segments.iter().any(|segment| {
                segment
                    .display_fragments
                    .iter()
                    .chain(segment.camera_fragments.iter().flatten())
                    .any(|path| path.extension().is_some_and(|extension| extension == "tmp"))
            }) {
                return Err(RecoveryError::Validation(
                    "Failed to stage a complete fragment prefix".into(),
                ));
            }
            debug!(
                elapsed_ms = analyzing.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization staged analysis ready"
            );
            Self::require_recoverable_tracks_for(&staged_recording, purpose)?;
            Self::require_local_fragments(&staged_recording)?;
            let validating = Instant::now();
            Self::validate_staged_inputs(&staged_recording, video_validation, &stand_ins)?;
            debug!(
                elapsed_ms = validating.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization staged inputs validated"
            );
            let remuxing = Instant::now();
            let recovered = Self::finalize_staged(
                &mut staged_recording,
                purpose,
                video_validation,
                &mut stand_ins,
                &mut restore_segment,
            )?;
            debug!(
                elapsed_ms = remuxing.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization media ready"
            );
            let config = ProjectConfiguration::load(&staged)?;
            config
                .validate()
                .map_err(|error| RecoveryError::Validation(error.to_string()))?;
            let persisted = RecordingMeta::load_for_project(&staged)
                .map_err(|error| RecoveryError::Validation(error.to_string()))?;
            if serde_json::to_value(persisted.studio_meta())?
                != serde_json::to_value(&recovered.meta)?
            {
                return Err(RecoveryError::Validation("Staged metadata mismatch".into()));
            }
            let syncing = Instant::now();
            sync_recovery_input(&staged)?;
            debug!(
                elapsed_ms = syncing.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization staging synced"
            );
            before_source_check(project, &staged)?;
            if purpose.keeps_failed_tracks_out() {
                Self::require_no_track_failure(project)?;
            }
            let rechecking = Instant::now();
            if recovery_snapshot(project)? != before {
                return Err(RecoveryError::Validation(
                    "Recording changed before publication".into(),
                ));
            }
            debug!(
                elapsed_ms = rechecking.elapsed().as_secs_f64() * 1000.0,
                "Studio finalization source rechecked"
            );
            Ok(recovered.meta)
        })();
        let meta = match prepared {
            Ok(meta) => meta,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&workspace);
                return Err(error);
            }
        };
        let published = if let Some(source) = &preparing_source {
            publish_recovery_with_source(project, &workspace, source)
        } else {
            publish(project, &workspace)
        };
        if let Err(error) = published {
            // A publication that rolled back cleanly finished its journal and
            // left the originals in place, so the workspace only holds the
            // staged copy. One that could not roll back keeps its journal and
            // workspace for the next lock to reconcile.
            if !project
                .join(RECOVERY_PUBLICATION)
                .try_exists()
                .unwrap_or(true)
                && !workspace
                    .join("original-segments")
                    .try_exists()
                    .unwrap_or(true)
                && let Err(cleanup) = std::fs::remove_dir_all(&workspace)
            {
                warn!(path = %workspace.display(), error = %cleanup, "Could not remove recovery workspace after a rolled back publication");
            }
            return Err(error);
        }
        if preparing_source.is_some()
            && let Some(job) = &mut preparing
        {
            job.mark_publication_succeeded();
        }
        debug!(
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Studio finalization complete"
        );
        if matches!(purpose, RecoveryPurpose::Finalize)
            && preparing_source.is_some()
            && let HeldRecoveryLock::Shared(lease) = &lock
            && let Err(error) = lease.retire_originals(project, &workspace)
        {
            warn!(path = %workspace.display(), %error, "Original media backup retained");
        }
        retired_diagnostics.keep();
        if deep_audit {
            spawn_studio_deep_audit(project.clone(), meta.clone());
        }
        Ok(RecoveredRecording {
            project_path: project.clone(),
            meta,
        })
    }

    fn validate_staged_inputs(
        recording: &IncompleteRecording,
        video_validation: VideoValidation,
        validated: &[u32],
    ) -> Result<(), RecoveryError> {
        recording
            .recoverable_segments
            .iter()
            .filter(|segment| !validated.contains(&segment.index))
            .try_for_each(|segment| {
                Self::validate_staged_segment(&recording.project_path, segment, video_validation)
            })
    }

    fn validate_staged_segment(
        project: &Path,
        segment: &RecoverableSegment,
        video_validation: VideoValidation,
    ) -> Result<(), RecoveryError> {
        if video_validation == VideoValidation::Full || segment.display_init_segment.is_none() {
            validate_recovery_video_inputs(
                &segment.display_fragments,
                segment.display_init_segment.as_deref(),
                project,
                video_validation,
            )?;
        }
        let display_dir = project.join(format!(
            "content/segments/segment-{}/display",
            segment.index
        ));
        if video_validation == VideoValidation::Full || segment.display_init_segment.is_none() {
            for (_, init, fragments) in Self::collect_respawn_groups(&display_dir, None, true) {
                validate_recovery_video_inputs(&fragments, Some(&init), project, video_validation)?;
            }
        }
        if let Some(fragments) = &segment.camera_fragments
            && (video_validation == VideoValidation::Full || segment.camera_init_segment.is_none())
        {
            validate_recovery_video_inputs(
                fragments,
                segment.camera_init_segment.as_deref(),
                project,
                video_validation,
            )?;
        }
        let audio = segment
            .mic_fragments
            .iter()
            .flatten()
            .chain(segment.system_audio_fragments.iter().flatten())
            .collect::<Vec<_>>();
        match video_validation {
            VideoValidation::Full => validate_recovered_audio_in_order(&audio),
            VideoValidation::Bounded => validate_recovered_audio_inputs_bounded(&audio),
        }
    }

    fn require_local_fragments(recording: &IncompleteRecording) -> Result<(), RecoveryError> {
        let content = recording.project_path.join("content").canonicalize()?;
        for segment in &recording.recoverable_segments {
            for path in segment
                .display_fragments
                .iter()
                .chain(segment.display_init_segment.iter())
                .chain(segment.camera_fragments.iter().flatten())
                .chain(segment.camera_init_segment.iter())
                .chain(segment.mic_fragments.iter().flatten())
                .chain(segment.system_audio_fragments.iter().flatten())
            {
                if !path.canonicalize()?.starts_with(&content) {
                    return Err(RecoveryError::Validation(
                        "Fragment escapes recording content".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn require_recoverable_tracks_for(
        recording: &IncompleteRecording,
        purpose: RecoveryPurpose,
    ) -> Result<(), RecoveryError> {
        if purpose.keeps_failed_tracks_out() {
            return Self::require_recoverable_tracks(recording);
        }
        if recording.is_audio_only() {
            if recording.meta.studio_meta().is_some_and(|studio| {
                matches!(studio.status(), StudioRecordingStatus::Failed { .. })
            }) {
                return if recording
                    .recoverable_segments
                    .iter()
                    .any(RecoverableSegment::has_sound)
                {
                    Ok(())
                } else {
                    Err(RecoveryError::NoRecoverableSegments)
                };
            }
            return Self::require_recoverable_tracks(recording);
        }
        if recording.recoverable_segments.iter().all(|segment| {
            segment.display_fragments.is_empty()
                && !(purpose.stands_in_for_missing_picture(recording)
                    && segment.has_sound_without_picture())
        }) {
            return Err(RecoveryError::NoRecoverableSegments);
        }
        Ok(())
    }

    fn require_recoverable_tracks(recording: &IncompleteRecording) -> Result<(), RecoveryError> {
        let Some(StudioRecordingMeta::MultipleSegments { inner }) = recording.meta.studio_meta()
        else {
            return Err(RecoveryError::Validation(
                "Recovery requires segmented Studio metadata".into(),
            ));
        };
        let legacy_omitted = legacy_omitted_tracks(&recording.meta, &recording.project_path)?;
        let mut indexes = std::collections::BTreeSet::new();
        for segment in &recording.recoverable_segments {
            if inner.audio_only && !segment.has_sound() {
                return Err(RecoveryError::NoRecoverableSegments);
            }
            if segment.has_sound_without_picture() && !inner.audio_only {
                continue;
            }
            if !indexes.insert(segment.index)
                || (segment.display_fragments.is_empty() && !segment.has_sound_without_picture())
            {
                return Err(RecoveryError::Validation(
                    "Missing or duplicate display segment".into(),
                ));
            }
            let original = inner.segments.get(segment.index as usize);
            let dir = recording
                .project_path
                .join(format!("content/segments/segment-{}", segment.index));
            for (name, known, fragments) in [
                (
                    "camera",
                    original.is_some_and(|s| s.camera.is_some()),
                    segment.camera_fragments.as_ref(),
                ),
                (
                    "audio-input",
                    original.is_some_and(|s| s.mic.is_some()),
                    segment.mic_fragments.as_ref(),
                ),
                (
                    "system_audio",
                    original.is_some_and(|s| s.system_audio.is_some()),
                    segment.system_audio_fragments.as_ref(),
                ),
            ] {
                let present = ["", ".mp4", ".m4a", ".ogg", ".mp3"]
                    .iter()
                    .any(|suffix| dir.join(format!("{name}{suffix}")).exists());
                let legacy_discarded = legacy_omitted.contains(&(segment.index as usize, name));
                if (known || (present && !legacy_discarded)) && fragments.is_none_or(Vec::is_empty)
                {
                    return Err(RecoveryError::Validation(format!(
                        "Missing or invalid {name} in segment {}",
                        segment.index
                    )));
                }
            }
        }
        for index in 0..inner.segments.len() {
            if !indexes.contains(&(index as u32)) {
                return Err(RecoveryError::Validation(format!(
                    "Missing display segment {index}"
                )));
            }
        }
        for entry in std::fs::read_dir(recording.project_path.join("content/segments"))? {
            let entry = entry?;
            let Some(index) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("segment-"))
                .and_then(|value| value.parse::<u32>().ok())
            else {
                continue;
            };

            if indexes.contains(&index) {
                continue;
            }

            // An interrupted resume, a crash or a power loss can leave a segment
            // directory behind that holds no media at all. It contributes
            // nothing to the recording, so ignoring it is what lets the segments
            // that do hold footage be recovered. A directory holding any
            // recoverable track is not that, and stays fatal: recovering around
            // it would silently drop that footage from the recording.
            if !Self::segment_holds_recoverable_media(&entry.path()) {
                warn!(
                    segment = index,
                    path = %entry.path().display(),
                    "Ignoring segment directory without recoverable media"
                );
                continue;
            }

            return Err(RecoveryError::Validation(format!(
                "Unrecoverable display segment {index}"
            )));
        }
        Ok(())
    }

    fn finalize_segment_video(
        recording: &IncompleteRecording,
        segment: &RecoverableSegment,
        segment_dir: &Path,
        video_validation: VideoValidation,
    ) -> Result<(), RecoveryError> {
        let video_started = Instant::now();
        let display_output = segment_dir.join("display.mp4");
        let display_dir = segment_dir.join("display");

        if segment.display_fragments.len() == 1 && segment.display_init_segment.is_none() {
            let source = &segment.display_fragments[0];
            if source != &display_output {
                finalization_info!("Moving single display fragment to {:?}", display_output);
                std::fs::rename(source, &display_output)?;
            }
            Self::validate_required_video(&display_output, "display", video_validation)?;
            if display_dir.exists()
                && let Err(e) = std::fs::remove_dir_all(&display_dir)
            {
                debug!("Failed to clean up display dir {:?}: {e}", display_dir);
            }
        } else if !segment.display_fragments.is_empty() {
            let finalize_result = if display_dir.exists() {
                Self::finalize_to_progressive_mp4_with_validation(
                    &display_dir,
                    &display_output,
                    None,
                    video_validation,
                    true,
                    None,
                )
                .map(|_| ())
            } else {
                Self::finalize_fragments_to_progressive_mp4(
                    &segment.display_fragments,
                    segment.display_init_segment.as_deref(),
                    &display_output,
                    "display",
                    video_validation,
                    None,
                )
            };

            match finalize_result {
                Ok(()) => {}
                Err(err) => {
                    if let Err(e) = std::fs::remove_file(&display_output)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        debug!(
                            "Failed to remove invalid display output {:?}: {e}",
                            display_output
                        );
                    }
                    return Err(err);
                }
            }

            if display_dir.exists()
                && let Err(e) = std::fs::remove_dir_all(&display_dir)
            {
                debug!("Failed to clean up display dir {:?}: {e}", display_dir);
            }
        }

        // Sync invariant: the remuxed display track must match the media
        // span the recorder persisted from its capture timestamps.
        if display_output.is_file()
            && let Some(expected) =
                Self::expected_display_duration_from_config(&recording.project_path, segment.index)
        {
            crate::output_validation::check_display_sync_span(&display_output, expected);
        }

        if let Some(camera_frags) = &segment.camera_fragments {
            let camera_output = segment_dir.join("camera.mp4");
            if camera_frags.len() == 1 && segment.camera_init_segment.is_none() {
                if camera_frags[0] != camera_output {
                    std::fs::rename(&camera_frags[0], &camera_output)?;
                }
                Self::validate_required_video(&camera_output, "camera", video_validation)?;
            } else {
                Self::finalize_fragments_to_progressive_mp4(
                    camera_frags,
                    segment.camera_init_segment.as_deref(),
                    &camera_output,
                    "camera",
                    video_validation,
                    None,
                )?;
            }
            let camera_dir = segment_dir.join("camera");
            if camera_dir.exists() {
                std::fs::remove_dir_all(camera_dir)?;
            }
        }

        debug!(
            segment = segment.index,
            elapsed_ms = video_started.elapsed().as_secs_f64() * 1000.0,
            "Studio finalization segment video ready"
        );
        Ok(())
    }

    fn finalize_segment_audio(
        segment: &RecoverableSegment,
        segment_dir: &Path,
    ) -> Result<(), RecoveryError> {
        let audio_started = Instant::now();

        if let Some(mic_frags) = &segment.mic_fragments {
            let mic_output =
                segment_dir.join(finalized_audio_name(segment_dir, "audio-input", mic_frags));
            if mic_frags.len() == 1 {
                let source = &mic_frags[0];
                let is_ogg = source.extension().map(|e| e == "ogg").unwrap_or(false);
                if mic_output
                    .extension()
                    .is_some_and(|extension| extension == "m4a")
                {
                    finalize_m4a(source, &mic_output)?;
                } else if source != &mic_output {
                    if is_ogg {
                        finalization_info!("Moving single mic fragment to {:?}", mic_output);
                        std::fs::rename(source, &mic_output)?;
                    } else {
                        finalization_info!("Transcoding single mic fragment to {:?}", mic_output);
                        concatenate_audio_to_ogg(mic_frags, &mic_output)
                            .map_err(RecoveryError::AudioConcat)?;
                        if let Err(e) = std::fs::remove_file(source) {
                            debug!("Failed to remove mic source {:?}: {e}", source);
                        }
                    }
                    let mic_dir = segment_dir.join("audio-input");
                    if mic_dir.exists()
                        && let Err(e) = std::fs::remove_dir_all(&mic_dir)
                    {
                        debug!("Failed to clean up mic dir {:?}: {e}", mic_dir);
                    }
                }
            } else if mic_frags.len() > 1 {
                finalization_info!(
                    "Concatenating {} mic fragments to {:?}",
                    mic_frags.len(),
                    mic_output
                );
                concatenate_audio_to_ogg(mic_frags, &mic_output)
                    .map_err(RecoveryError::AudioConcat)?;

                for fragment in mic_frags {
                    if let Err(e) = std::fs::remove_file(fragment) {
                        debug!("Failed to remove mic fragment {:?}: {e}", fragment);
                    }
                }
                let mic_dir = segment_dir.join("audio-input");
                if mic_dir.exists()
                    && let Err(e) = std::fs::remove_dir_all(&mic_dir)
                {
                    debug!("Failed to clean up mic dir {:?}: {e}", mic_dir);
                }
            }
        }

        if let Some(system_frags) = &segment.system_audio_fragments {
            let system_output = segment_dir.join(finalized_audio_name(
                segment_dir,
                "system_audio",
                system_frags,
            ));
            if system_frags.len() == 1 {
                let source = &system_frags[0];
                let is_ogg = source.extension().map(|e| e == "ogg").unwrap_or(false);
                if system_output
                    .extension()
                    .is_some_and(|extension| extension == "m4a")
                {
                    finalize_m4a(source, &system_output)?;
                } else if source != &system_output {
                    if is_ogg {
                        finalization_info!(
                            "Moving single system audio fragment to {:?}",
                            system_output
                        );
                        std::fs::rename(source, &system_output)?;
                    } else {
                        finalization_info!(
                            "Transcoding single system audio fragment to {:?}",
                            system_output
                        );
                        concatenate_audio_to_ogg(system_frags, &system_output)
                            .map_err(RecoveryError::AudioConcat)?;
                        if let Err(e) = std::fs::remove_file(source) {
                            debug!("Failed to remove system audio source {:?}: {e}", source);
                        }
                    }
                    let system_dir = segment_dir.join("system_audio");
                    if system_dir.exists()
                        && let Err(e) = std::fs::remove_dir_all(&system_dir)
                    {
                        debug!("Failed to clean up system audio dir {:?}: {e}", system_dir);
                    }
                }
            } else if system_frags.len() > 1 {
                finalization_info!(
                    "Concatenating {} system audio fragments to {:?}",
                    system_frags.len(),
                    system_output
                );
                concatenate_audio_to_ogg(system_frags, &system_output)
                    .map_err(RecoveryError::AudioConcat)?;

                for fragment in system_frags {
                    if let Err(e) = std::fs::remove_file(fragment) {
                        debug!("Failed to remove system audio fragment {:?}: {e}", fragment);
                    }
                }
                let system_dir = segment_dir.join("system_audio");
                if system_dir.exists()
                    && let Err(e) = std::fs::remove_dir_all(&system_dir)
                {
                    debug!("Failed to clean up system audio dir {:?}: {e}", system_dir);
                }
            }
        }
        debug!(
            segment = segment.index,
            elapsed_ms = audio_started.elapsed().as_secs_f64() * 1000.0,
            "Studio finalization segment audio remuxed"
        );
        Ok(())
    }

    fn validate_segment_audio(
        segment: &RecoverableSegment,
        segment_dir: &Path,
        video_validation: VideoValidation,
    ) -> [Option<Result<(), RecoveryError>>; 2] {
        [
            ("audio-input", segment.mic_fragments.as_deref()),
            ("system_audio", segment.system_audio_fragments.as_deref()),
        ]
        .map(|(stem, fragments)| {
            fragments.map(|fragments| {
                validate_recovery_track(
                    &segment_dir.join(finalized_audio_name(segment_dir, stem, fragments)),
                    ffmpeg::media::Type::Audio,
                    video_validation,
                )
            })
        })
    }

    fn finalize_segment(
        recording: &IncompleteRecording,
        segment: &RecoverableSegment,
        video_validation: VideoValidation,
    ) -> Result<[Option<Result<(), RecoveryError>>; 2], RecoveryError> {
        let segment_dir = recording
            .project_path
            .join("content/segments")
            .join(format!("segment-{}", segment.index));

        let (video, audio) = std::thread::scope(|scope| {
            let audio = std::thread::Builder::new()
                .name("studio-audio-finalize".into())
                .stack_size(AUDIO_FINALIZE_STACK_SIZE)
                .spawn_scoped(scope, || {
                    Self::finalize_segment_audio(segment, &segment_dir).map(|()| {
                        Self::validate_segment_audio(segment, &segment_dir, video_validation)
                    })
                })
                .ok();
            let video =
                Self::finalize_segment_video(recording, segment, &segment_dir, video_validation);
            (video, audio.map(|handle| handle.join()))
        });
        video?;
        Ok(match audio {
            Some(Ok(audio)) => audio?,
            Some(Err(_)) => {
                return Err(RecoveryError::Validation(
                    "Studio audio finalization panicked".into(),
                ));
            }
            None => {
                Self::finalize_segment_audio(segment, &segment_dir)?;
                Default::default()
            }
        })
    }

    fn validate_segment_outputs(
        project: &Path,
        segment: &RecoverableSegment,
        video_validation: VideoValidation,
        [mic_validation, system_validation]: [Option<Result<(), RecoveryError>>; 2],
    ) -> Result<(), RecoveryError> {
        let dir = project.join(format!("content/segments/segment-{}", segment.index));
        if video_validation == VideoValidation::Full {
            validate_recovery_track(
                &dir.join("display.mp4"),
                ffmpeg::media::Type::Video,
                video_validation,
            )?;
        }
        for (fragments, audio_stem, kind, validated) in [
            (
                segment.camera_fragments.as_deref(),
                None,
                ffmpeg::media::Type::Video,
                None,
            ),
            (
                segment.mic_fragments.as_deref(),
                Some("audio-input"),
                ffmpeg::media::Type::Audio,
                mic_validation,
            ),
            (
                segment.system_audio_fragments.as_deref(),
                Some("system_audio"),
                ffmpeg::media::Type::Audio,
                system_validation,
            ),
        ] {
            if let Some(fragments) = fragments
                && (kind != ffmpeg::media::Type::Video || video_validation == VideoValidation::Full)
            {
                match validated {
                    Some(result) => result?,
                    None => {
                        let name = audio_stem.map_or_else(
                            || "camera.mp4".to_string(),
                            |stem| finalized_audio_name(&dir, stem, fragments),
                        );
                        validate_recovery_track(&dir.join(name), kind, video_validation)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// A stand-in segment that fails here is left out like one that could not
    /// be given its stand-in (see `stand_in_for_missing_pictures`), as long as
    /// another segment kept picture.
    fn finalize_staged(
        recording: &mut IncompleteRecording,
        purpose: RecoveryPurpose,
        video_validation: VideoValidation,
        stand_ins: &mut Vec<u32>,
        restore: &mut dyn FnMut(u32) -> Result<(), RecoveryError>,
    ) -> Result<RecoveredRecording, RecoveryError> {
        if purpose.keeps_failed_tracks_out() {
            Self::require_no_track_failure(&recording.project_path)?;
        }
        if recording.recoverable_segments.is_empty() {
            return Err(RecoveryError::NoRecoverableSegments);
        }

        let picture_recorded = !recording.is_audio_only()
            && recording
                .recoverable_segments
                .iter()
                .any(|segment| !stand_ins.contains(&segment.index));
        let can_be_left_out = |index: u32| picture_recorded && stand_ins.contains(&index);
        let mut left_out = Vec::new();

        let mut audio_validations = Vec::with_capacity(recording.recoverable_segments.len());
        for segment in &recording.recoverable_segments {
            match Self::finalize_segment(recording, segment, video_validation) {
                Ok(validations) => audio_validations.push(Some(validations)),
                Err(error) if can_be_left_out(segment.index) => {
                    Self::leave_out_stand_in(segment.index, &error, restore)?;
                    left_out.push(segment.index);
                    audio_validations.push(None);
                }
                Err(error) => return Err(error),
            }
        }

        let validating = Instant::now();
        for (segment, validations) in recording.recoverable_segments.iter().zip(audio_validations) {
            let Some(validations) = validations else {
                continue;
            };
            match Self::validate_segment_outputs(
                &recording.project_path,
                segment,
                video_validation,
                validations,
            ) {
                Ok(()) => {}
                Err(error) if can_be_left_out(segment.index) => {
                    Self::leave_out_stand_in(segment.index, &error, restore)?;
                    left_out.push(segment.index);
                }
                Err(error) => return Err(error),
            }
        }
        debug!(
            elapsed_ms = validating.elapsed().as_secs_f64() * 1000.0,
            "Studio finalization output tracks validated"
        );
        recording
            .recoverable_segments
            .retain(|segment| !left_out.contains(&segment.index));
        stand_ins.retain(|index| !left_out.contains(index));
        let recording = &*recording;
        let meta = Self::build_recovered_meta(recording, stand_ins)?;

        let mut recording_meta = recording.meta.clone();
        recording_meta.inner = RecordingMetaInner::Studio(Box::new(meta.clone()));
        recording_meta
            .save_for_project_with_retry()
            .map_err(|error| RecoveryError::meta_save(&recording.project_path, error))?;

        Self::create_project_config(recording, &meta, purpose)?;

        finalization_info!(
            "{} at {:?}",
            purpose.success_message(),
            recording.project_path
        );

        Ok(RecoveredRecording {
            project_path: recording.project_path.clone(),
            meta,
        })
    }

    pub fn finalize_to_progressive_mp4(
        fragmented_dir: &Path,
        output: &Path,
    ) -> Result<PathBuf, RecoveryError> {
        Self::finalize_to_progressive_mp4_with_health(fragmented_dir, output, None)
    }

    pub fn validate_instant_output(
        project_path: &Path,
        required_audio: bool,
    ) -> Result<PathBuf, RecoveryError> {
        let content = project_path.join("content");
        let output = content.join("output.mp4");
        for path in [project_path, content.as_path(), output.as_path()] {
            reject_recovery_link(&path.symlink_metadata()?)?;
        }
        Self::require_no_track_failure(project_path)?;
        validate_recovered_track(&output, ffmpeg::media::Type::Video)?;
        probe_video_seek_points(&output, EXPORT_SEEK_PROBE_SAMPLE_COUNT)
            .map_err(RecoveryError::UnplayableVideo)?;
        let input = ffmpeg::format::input(&output)
            .map_err(|error| RecoveryError::Validation(error.to_string()))?;
        let has_audio = input.streams().best(ffmpeg::media::Type::Audio).is_some();
        drop(input);
        if required_audio || has_audio {
            validate_recovered_track(&output, ffmpeg::media::Type::Audio)?;
        }
        Ok(output)
    }

    pub fn finalize_instant_output(
        display_dir: &Path,
        audio_dir: &Path,
        output: &Path,
    ) -> Result<PathBuf, RecoveryError> {
        Self::finalize_instant_output_with_completion(display_dir, audio_dir, output, None)
    }

    pub fn salvage_instant_output(
        display_dir: &Path,
        audio_dir: &Path,
        output: &Path,
        expected_failure: &str,
    ) -> Result<PathBuf, RecoveryError> {
        if !matches!(
            expected_failure,
            crate::instant_audio::INCOMPLETE_MESSAGE
                | crate::instant_video::INCOMPLETE_MESSAGE
                | "Audio and video are incomplete. The recording was saved locally only."
        ) {
            return Err(RecoveryError::Validation(
                "Unknown Instant media failure".into(),
            ));
        }
        let destination = SalvageDirectory::pin(output)?;
        Self::finalize_instant_output_with(
            display_dir,
            audio_dir,
            output,
            None,
            Some(expected_failure),
            |source, output| destination.publish(source, output),
            |workspace| std::fs::remove_dir_all(workspace),
        )
    }

    pub fn finalize_completed_instant_output(
        display_dir: &Path,
        audio_dir: &Path,
        output: &Path,
        completion: crate::instant_recording::CleanInstantRecording,
    ) -> Result<PathBuf, RecoveryError> {
        Self::finalize_instant_output_with_completion(
            display_dir,
            audio_dir,
            output,
            Some(completion.into_parts()),
        )
    }

    fn finalize_instant_output_with_completion(
        display_dir: &Path,
        audio_dir: &Path,
        output: &Path,
        completion: Option<(PathBuf, bool)>,
    ) -> Result<PathBuf, RecoveryError> {
        Self::finalize_instant_output_with(
            display_dir,
            audio_dir,
            output,
            completion,
            None,
            |source, destination| std::fs::rename(source, destination),
            |workspace| std::fs::remove_dir_all(workspace),
        )
    }

    fn finalize_instant_output_with(
        display_dir: &Path,
        audio_dir: &Path,
        output: &Path,
        completion: Option<(PathBuf, bool)>,
        salvage: Option<&str>,
        publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
        cleanup: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<PathBuf, RecoveryError> {
        let content = output
            .parent()
            .ok_or_else(|| RecoveryError::Validation("Instant output has no parent".into()))?;
        if display_dir.parent() != Some(content) || audio_dir.parent() != Some(content) {
            return Err(RecoveryError::Validation(
                "Instant tracks must share the output directory".into(),
            ));
        }
        let project = content
            .parent()
            .ok_or_else(|| RecoveryError::Validation("Instant content has no project".into()))?;
        if content.file_name().is_none_or(|name| name != "content") {
            return Err(RecoveryError::Validation(
                "Instant tracks must be in project content".into(),
            ));
        }
        if salvage.is_some()
            && (completion.is_some()
                || display_dir != content.join("display")
                || audio_dir != content.join("audio")
                || output != content.join("output.mp4"))
        {
            return Err(RecoveryError::Validation(
                "Unexpected Instant salvage paths".into(),
            ));
        }
        let (video_validation, completed_audio) = match completion {
            Some((completed_project, expected_audio)) => {
                if completed_project != project {
                    return Err(RecoveryError::Validation(
                        "Instant completion belongs to another recording".into(),
                    ));
                }
                if display_dir != content.join("display")
                    || audio_dir != content.join("audio")
                    || output != content.join("output.mp4")
                {
                    return Err(RecoveryError::Validation(
                        "Instant completion must use the recorded track and output paths".into(),
                    ));
                }
                (VideoValidation::Bounded, expected_audio)
            }
            None => (VideoValidation::Full, false),
        };
        let staging_durability = match video_validation {
            VideoValidation::Full => RecoveryCopyDurability::Durable,
            VideoValidation::Bounded => RecoveryCopyDurability::Deferred,
        };
        #[cfg(target_os = "macos")]
        if crate::instant_video::writer_active(content).map_err(RecoveryError::Validation)? {
            return Err(RecoveryError::RecordingInProgress);
        }
        let _release = if let Some(expected) = salvage {
            validate_recovery_paths(project)?;
            Self::require_local_salvage(project, content, output, expected)?;
            None
        } else {
            Some(recording_lock::ReleaseWhenDone(project))
        };
        Self::require_no_track_failure(project)?;
        let _lock = if salvage.is_some() {
            RecoveryLock::acquire_with(project, |root| {
                match root.join(RECOVERY_PUBLICATION).symlink_metadata() {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e.into()),
                    Ok(_) => Err(RecoveryError::Validation(
                        "Interrupted recovery publication requires attention".into(),
                    )),
                }
            })?
        } else {
            RecoveryLock::acquire(project)?
        };
        let before = recovery_snapshot(project)?;
        let mut expected_audio = completed_audio || audio_dir.try_exists()?;
        if let Some(expected) = salvage {
            Self::require_local_salvage(project, content, output, expected)?;
        } else if project.join("recording-meta.json").try_exists()? {
            let meta = RecordingMeta::load_for_project(project)
                .map_err(|error| RecoveryError::Validation(error.to_string()))?;
            match meta.inner {
                RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
                    error,
                }) => {
                    return Err(RecoveryError::RequiredTrackFailure(error));
                }
                RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Complete {
                    sample_rate,
                    ..
                }) => {
                    expected_audio |= sample_rate.is_some();
                }
                RecordingMetaInner::Instant(_) => {}
                _ => {
                    return Err(RecoveryError::Validation(
                        "Instant output requires Instant metadata".into(),
                    ));
                }
            }
        }
        let workspace = project.join(format!(".recovery-{}", uuid::Uuid::new_v4()));
        let mut scratch = if before.keys().any(|path| instant_scratch::is_pending(path)) {
            Some(instant_scratch::ScratchDirectory::create(&workspace)?)
        } else {
            create_private_recovery_dir(&workspace)?;
            None
        };
        let staged = workspace.join("content");
        let result = (|| {
            if let Some(directory) = &mut scratch {
                directory.stage_content(content, staging_durability)?;
            } else {
                copy_recovery_input_with_durability(content, &staged, staging_durability)?;
            }
            let mut torn = Vec::new();
            collect_torn_tails(&staged, false, &mut torn)?;
            let display = staged.join(
                display_dir
                    .file_name()
                    .ok_or_else(|| RecoveryError::Validation("Missing display name".into()))?,
            );
            let audio = staged.join(
                audio_dir
                    .file_name()
                    .ok_or_else(|| RecoveryError::Validation("Missing audio name".into()))?,
            );
            let final_output = staged.join(
                output
                    .file_name()
                    .ok_or_else(|| RecoveryError::Validation("Missing output name".into()))?,
            );
            if final_output.is_file()
                && let Ok(input) = ffmpeg::format::input(&final_output)
            {
                expected_audio |= input.streams().best(ffmpeg::media::Type::Audio).is_some();
            }
            if expected_audio && !audio.is_dir() {
                return Err(RecoveryError::Validation(
                    "Missing required Instant audio".into(),
                ));
            }
            if let Some(directory) = &mut scratch {
                directory.prepare_content(&staged, &display, &audio)?;
                directory.verify_tracks(&staged)?;
            }
            let video = Self::find_complete_fragments_with_init(&display);
            let (missing_video, missing_audio) = if video_validation == VideoValidation::Full
                && output == content.join("output.mp4")
            {
                let missing = |track: &Path, selected: &[PathBuf]| {
                    torn.iter()
                        .any(|path| path.parent() == Some(track) && !selected.contains(path))
                };
                let missing_audio = torn
                    .iter()
                    .any(|path| path.parent() == Some(audio.as_path()))
                    && missing(
                        &audio,
                        &Self::find_complete_fragments_with_init(&audio).fragments,
                    );
                let mut respawns = None;
                let missing_respawn = torn.iter().any(|path| {
                    let Some(dir) = path.parent() else {
                        return false;
                    };
                    dir.parent() == Some(display.as_path())
                        && respawn_directory_index(dir).is_some()
                        && !respawns
                            .get_or_insert_with(|| {
                                Self::collect_respawn_groups(&display, None, false)
                            })
                            .iter()
                            .any(|(_, _, fragments)| fragments.contains(path))
                });
                (
                    missing(&display, &video.fragments) || missing_respawn,
                    missing_audio,
                )
            } else {
                (false, false)
            };
            let partial_destination = if (missing_video || missing_audio) && salvage.is_none() {
                if before.contains_key(Path::new("content/output.mp4")) {
                    return Err(RecoveryError::Validation(
                        "Recovery would omit part of the recording. The existing output.mp4 was kept.".into(),
                    ));
                }
                Some(SalvageDirectory::pin(output)?)
            } else {
                None
            };
            if video_validation == VideoValidation::Full || video.init_segment.is_none() {
                validate_recovery_video_inputs(
                    &video.fragments,
                    video.init_segment.as_deref(),
                    &workspace,
                    video_validation,
                )?;
            }
            let final_audio_validation = Self::finalize_instant_staged(
                &display,
                &audio,
                &final_output,
                video_validation,
                expected_audio,
                scratch
                    .as_mut()
                    .filter(|_| final_output == staged.join("output.mp4")),
            )?;
            if video_validation == VideoValidation::Full {
                validate_recovery_track(
                    &final_output,
                    ffmpeg::media::Type::Video,
                    video_validation,
                )?;
            }
            if expected_audio {
                match final_audio_validation {
                    Some(result) => result?,
                    None => validate_recovered_track(&final_output, ffmpeg::media::Type::Audio)?,
                }
            }
            sync_recovery_input(&final_output)?;
            if missing_video {
                record_omitted_tail(project, &final_output, "video")?;
            }
            if missing_audio {
                record_omitted_tail(project, &final_output, "audio")?;
            }
            Self::require_no_track_failure(project)?;
            if recovery_snapshot(project)? != before {
                return Err(RecoveryError::Validation(
                    "Instant recording changed during finalization".into(),
                ));
            }
            if let Some(expected) = salvage {
                Self::require_local_salvage(project, content, output, expected)?;
            } else if output.try_exists()? {
                if let Some(directory) = &mut scratch {
                    directory.backup_output(output)?;
                } else {
                    copy_recovery_input(output, &workspace.join("original-output.mp4"))?;
                }
            }
            if let Some(directory) = &scratch {
                directory.verify_tracks(&staged)?;
            }
            if let Some(destination) = partial_destination {
                destination.publish(&final_output, output)?;
            } else {
                publish(&final_output, output)?;
            }
            Ok(output.to_path_buf())
        })();
        if result.is_err()
            && let Some(directory) = &mut scratch
        {
            if !matches!(recovery_snapshot(project), Ok(current) if current == before) {
                warn!(path = %workspace.display(), "Retaining Instant recovery files because the original recording changed");
                return result;
            }
            directory.retire_outputs();
        }
        let cleaned = match scratch {
            Some(directory) => directory.clean_files(),
            None => cleanup(&workspace),
        };
        if let Err(error) = cleaned {
            warn!(path = %workspace.display(), %error, "Could not remove temporary Instant finalization workspace");
        }
        result
    }

    fn require_local_salvage(
        project: &Path,
        content: &Path,
        output: &Path,
        expected: &str,
    ) -> Result<(), RecoveryError> {
        crate::instant_video::ensure_finished(content).map_err(RecoveryError::Validation)?;
        match output.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => {
                return Err(RecoveryError::Validation(
                    "Instant output already exists".into(),
                ));
            }
        }
        let meta = RecordingMeta::load_for_project(project)
            .map_err(|error| RecoveryError::Validation(error.to_string()))?;
        match meta.inner {
            RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed { error })
                if error == expected =>
            {
                if !content.join("audio").try_exists()? {
                    Self::check_salvage_audio_intent(project, expected)?;
                }
                Ok(())
            }
            _ => Err(RecoveryError::Validation(
                "Instant failure no longer matches the requested salvage".into(),
            )),
        }
    }

    fn check_salvage_audio_intent(project: &Path, expected: &str) -> Result<(), RecoveryError> {
        for (name, key) in [
            ("tauri-upload.json", "required_audio"),
            ("instant-upload.json", "requested_audio"),
        ] {
            let path = project.join(name);
            match path.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
                Ok(metadata) => reject_recovery_link(&metadata)?,
            }
            let file = open_recovery_publication_file(&path)?;
            if file.metadata()?.len() > 65_536 {
                return Err(RecoveryError::Validation(
                    "Invalid Instant upload intent".into(),
                ));
            }
            let intent: serde_json::Value =
                serde_json::from_reader(std::io::Read::take(file, 65_537))?;
            if let Some(value) = intent.get(key).filter(|value| !value.is_null()) {
                let required = value.as_bool().ok_or_else(|| {
                    RecoveryError::Validation("Invalid Instant audio intent".into())
                })?;
                if required && expected == crate::instant_video::INCOMPLETE_MESSAGE {
                    return Err(RecoveryError::Validation(
                        "Missing required Instant audio".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn finalize_instant_staged(
        display_dir: &Path,
        audio_dir: &Path,
        output: &Path,
        video_validation: VideoValidation,
        validate_output_audio: bool,
        mut scratch: Option<&mut instant_scratch::ScratchDirectory>,
    ) -> Result<Option<Result<(), RecoveryError>>, RecoveryError> {
        if !audio_dir.exists() {
            Self::finalize_to_progressive_mp4_with_validation(
                display_dir,
                output,
                None,
                video_validation,
                false,
                scratch,
            )?;
            return Ok(None);
        }

        let audio_info = Self::find_complete_fragments_with_init(audio_dir);
        if audio_info.fragments.is_empty() {
            return Err(RecoveryError::Validation(
                "Required Instant audio has no recoverable fragments".into(),
            ));
        }

        let parent = output.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let stem = output
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("instant");
        let video_output = parent.join(format!("{stem}.video.mp4"));
        let audio_output = parent.join(format!("{stem}.audio.mp4"));
        let merged_output = parent.join(format!("{stem}.merged.mp4"));

        let result = (|| {
            let finalize_audio = || {
                let validated = validate_recovery_track_inputs(
                    &audio_info.fragments,
                    audio_info.init_segment.as_deref(),
                    parent,
                    ffmpeg::media::Type::Audio,
                    VideoValidation::Full,
                );
                validated.map(|()| {
                    Self::finalize_audio_fragments_to_progressive_mp4(
                        &audio_info.fragments,
                        audio_info.init_segment.as_deref(),
                        &audio_output,
                        "audio",
                    )
                })
            };
            let (audio, video) = std::thread::scope(|scope| {
                let audio = std::thread::Builder::new()
                    .name("instant-audio-finalize".into())
                    .stack_size(AUDIO_FINALIZE_STACK_SIZE)
                    .spawn_scoped(scope, finalize_audio)
                    .ok();
                let video = Self::finalize_to_progressive_mp4_with_validation(
                    display_dir,
                    &video_output,
                    None,
                    video_validation,
                    false,
                    scratch.as_deref_mut(),
                );
                let audio = match audio {
                    Some(handle) => handle.join().unwrap_or_else(|_| {
                        Err(RecoveryError::Validation(
                            "Instant audio finalization panicked".into(),
                        ))
                    }),
                    None => finalize_audio(),
                };
                (audio, video)
            });
            let audio_concat = audio?;
            video?;
            audio_concat?;
            merge_video_audio(&video_output, &audio_output, &merged_output)
                .map_err(RecoveryError::MediaMerge)?;
            let (video, audio) = std::thread::scope(|scope| {
                let audio = validate_output_audio
                    .then(|| {
                        std::thread::Builder::new()
                            .name("instant-audio-validate".into())
                            .stack_size(AUDIO_FINALIZE_STACK_SIZE)
                            .spawn_scoped(scope, || {
                                validate_recovered_track(&merged_output, ffmpeg::media::Type::Audio)
                            })
                            .ok()
                    })
                    .flatten();
                let video = Self::check_required_video(&merged_output, "display", video_validation);
                (video, audio.and_then(|handle| handle.join().ok()))
            });
            let audio = match video? {
                Ok(()) => audio,
                Err(seek_error) => {
                    Self::normalize_required_video(
                        &merged_output,
                        "display",
                        video_validation,
                        &seek_error,
                        None,
                    )?;
                    None
                }
            };
            replace_file(&merged_output, output)?;
            if let Some(directory) = scratch.as_deref_mut() {
                directory.remember_output(output);
            }
            Ok(audio)
        })();

        for path in [&video_output, &audio_output, &merged_output] {
            if path == &video_output
                && let Some(directory) = scratch.as_deref_mut()
            {
                if let Err(error) = directory.remove_intermediate(path) {
                    warn!(path = %path.display(), %error, "Preserving unverified intermediate");
                }
            } else if path.exists() && path != output {
                let _ = std::fs::remove_file(path);
            }
        }

        result
    }

    pub fn finalize_to_progressive_mp4_with_health(
        fragmented_dir: &Path,
        output: &Path,
        health_tx: Option<&HealthSender>,
    ) -> Result<PathBuf, RecoveryError> {
        Self::finalize_to_progressive_mp4_with_validation(
            fragmented_dir,
            output,
            health_tx,
            VideoValidation::Full,
            true,
            None,
        )
    }

    fn finalize_to_progressive_mp4_with_validation(
        fragmented_dir: &Path,
        output: &Path,
        health_tx: Option<&HealthSender>,
        video_validation: VideoValidation,
        recover_complete_prefixes: bool,
        mut scratch: Option<&mut instant_scratch::ScratchDirectory>,
    ) -> Result<PathBuf, RecoveryError> {
        if recover_complete_prefixes {
            Self::rescue_pending_tmp_fragments(fragmented_dir, health_tx, true);
        }

        let info = Self::find_complete_fragments_with_init(fragmented_dir);
        let respawn_groups =
            Self::collect_respawn_groups(fragmented_dir, health_tx, recover_complete_prefixes);

        if respawn_groups.is_empty() {
            Self::finalize_fragments_to_progressive_mp4(
                &info.fragments,
                info.init_segment.as_deref(),
                output,
                "display",
                video_validation,
                scratch.as_deref_mut(),
            )?;
            return Ok(output.to_path_buf());
        }

        let mut group_outputs: Vec<PathBuf> = Vec::new();
        let mut temp_paths: Vec<PathBuf> = Vec::new();
        let stem = output
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("recovered");
        let parent = output.parent().unwrap_or_else(|| Path::new("."));

        if !info.fragments.is_empty() {
            let main_tmp = parent.join(format!("{stem}.main.mp4"));
            Self::finalize_fragments_to_progressive_mp4(
                &info.fragments,
                info.init_segment.as_deref(),
                &main_tmp,
                "display",
                video_validation,
                scratch.as_deref_mut(),
            )?;
            temp_paths.push(main_tmp.clone());
            group_outputs.push(main_tmp);
        }

        for (n, init, fragments) in respawn_groups {
            let group_tmp = parent.join(format!("{stem}.respawn-{n}.mp4"));
            Self::finalize_fragments_to_progressive_mp4(
                &fragments,
                Some(init.as_path()),
                &group_tmp,
                &format!("display respawn-{n}"),
                video_validation,
                scratch.as_deref_mut(),
            )?;
            temp_paths.push(group_tmp.clone());
            group_outputs.push(group_tmp);
        }

        let concat_result = if group_outputs.len() == 1 {
            std::fs::rename(&group_outputs[0], output)
                .map_err(|e| RecoveryError::VideoConcat(cap_enc_ffmpeg::remux::RemuxError::Io(e)))
        } else {
            concatenate_video_fragments_on_timeline(&group_outputs, output)
                .map_err(RecoveryError::VideoConcat)
        };

        for tmp in &temp_paths {
            if let Some(directory) = scratch.as_deref_mut() {
                if let Err(error) = directory.remove_intermediate(tmp) {
                    warn!(path = %tmp.display(), %error, "Preserving unverified intermediate");
                }
            } else if tmp.exists() && tmp != output {
                let _ = std::fs::remove_file(tmp);
            }
        }

        concat_result?;
        if let Some(directory) = scratch.as_deref_mut() {
            directory.remember_output(output);
        }
        Self::validate_staged_video(output, "display", video_validation, scratch)?;

        Ok(output.to_path_buf())
    }

    fn finalize_fragments_to_progressive_mp4(
        fragments: &[PathBuf],
        init_segment: Option<&Path>,
        output: &Path,
        label: &str,
        video_validation: VideoValidation,
        mut scratch: Option<&mut instant_scratch::ScratchDirectory>,
    ) -> Result<(), RecoveryError> {
        if fragments.is_empty() {
            return Err(RecoveryError::NoRecoverableSegments);
        }

        if let (Some(init), VideoValidation::Bounded, Some(directory)) =
            (init_segment, video_validation, scratch.as_deref_mut())
        {
            directory.write_validated_video(init, fragments, output)?;
            return Self::validate_staged_video(output, label, video_validation, scratch);
        }

        let output_existed = output.try_exists().unwrap_or(false);
        if let Some(init_path) = init_segment {
            finalization_info!(
                "Concatenating {} M4S {label} segments with init to {:?}",
                fragments.len(),
                output
            );
            if let Err(error) =
                concatenate_m4s_segments_with_init_validated(init_path, fragments, output)
            {
                if !output_existed
                    && output.is_file()
                    && let Err(remove_error) = std::fs::remove_file(output)
                {
                    debug!(
                        path = %output.display(),
                        %remove_error,
                        "Could not remove partial video output after failed concatenation"
                    );
                }
                return Err(RecoveryError::VideoConcat(error));
            }
        } else {
            finalization_info!(
                "Concatenating {} {label} fragments to {:?}",
                fragments.len(),
                output
            );
            if let Err(error) = concatenate_video_fragments(fragments, output) {
                if !output_existed
                    && output.is_file()
                    && let Err(remove_error) = std::fs::remove_file(output)
                {
                    debug!(
                        path = %output.display(),
                        %remove_error,
                        "Could not remove partial video output after failed concatenation"
                    );
                }
                return Err(RecoveryError::VideoConcat(error));
            }
        }

        if let Some(directory) = scratch.as_deref_mut() {
            directory.remember_output(output);
        }
        Self::validate_staged_video(output, label, video_validation, scratch)
    }

    fn finalize_audio_fragments_to_progressive_mp4(
        fragments: &[PathBuf],
        init_segment: Option<&Path>,
        output: &Path,
        label: &str,
    ) -> Result<(), RecoveryError> {
        if fragments.is_empty() {
            return Err(RecoveryError::NoRecoverableSegments);
        }

        if let Some(init_path) = init_segment {
            finalization_info!(
                "Concatenating {} M4S {label} segments with init to {:?}",
                fragments.len(),
                output
            );
            concatenate_m4s_segments_with_init(init_path, fragments, output)
                .map_err(RecoveryError::AudioConcat)?;
        } else {
            finalization_info!(
                "Concatenating {} {label} fragments to {:?}",
                fragments.len(),
                output
            );
            concatenate_video_fragments(fragments, output).map_err(RecoveryError::AudioConcat)?;
        }

        Ok(())
    }

    fn validate_required_video(
        path: &Path,
        label: &str,
        video_validation: VideoValidation,
    ) -> Result<(), RecoveryError> {
        Self::validate_staged_video(path, label, video_validation, None)
    }

    fn validate_staged_video(
        path: &Path,
        label: &str,
        video_validation: VideoValidation,
        scratch: Option<&mut instant_scratch::ScratchDirectory>,
    ) -> Result<(), RecoveryError> {
        if let Err(seek_error) = Self::check_required_video(path, label, video_validation)? {
            Self::normalize_required_video(path, label, video_validation, &seek_error, scratch)?;
        }
        Ok(())
    }

    fn check_required_video(
        path: &Path,
        label: &str,
        video_validation: VideoValidation,
    ) -> Result<Result<(), String>, RecoveryError> {
        finalization_info!("Validating finalized {} video: {:?}", label, path);

        if video_validation == VideoValidation::Full {
            Self::ensure_video_decodes(path, label)?;
        }

        let (seek_result, track_result) = std::thread::scope(|scope| {
            let track = (video_validation == VideoValidation::Bounded).then(|| {
                scope.spawn(|| {
                    validate_recovery_track(path, ffmpeg::media::Type::Video, video_validation)
                })
            });
            let seek = probe_video_seek_points(path, EXPORT_SEEK_PROBE_SAMPLE_COUNT);
            let track = track.map(|handle| {
                handle.join().unwrap_or_else(|_| {
                    Err(RecoveryError::Validation(format!(
                        "{label} video track validation panicked"
                    )))
                })
            });
            (seek, track)
        });

        match seek_result {
            Ok(()) => {
                if let Some(track_result) = track_result {
                    track_result?;
                }
                Ok(Ok(()))
            }
            Err(seek_error) => Ok(Err(seek_error)),
        }
    }

    fn normalize_required_video(
        path: &Path,
        label: &str,
        video_validation: VideoValidation,
        seek_error: &str,
        scratch: Option<&mut instant_scratch::ScratchDirectory>,
    ) -> Result<(), RecoveryError> {
        finalization_info!(
            "Finalized {} video failed seek validation, normalizing via remux: {}",
            label,
            seek_error
        );
        Self::normalize_recovered_video(path, label, scratch)?;
        if video_validation == VideoValidation::Bounded {
            validate_recovery_track(path, ffmpeg::media::Type::Video, video_validation)?;
        }
        Ok(())
    }

    fn ensure_video_decodes(path: &Path, label: &str) -> Result<(), RecoveryError> {
        match probe_video_can_decode(path) {
            Ok(true) => Ok(()),
            Ok(false) => Err(RecoveryError::UnplayableVideo(format!(
                "{label} video has no decodable frames: {path:?}"
            ))),
            Err(e) => Err(RecoveryError::UnplayableVideo(format!(
                "{label} video validation failed for {path:?}: {e}"
            ))),
        }
    }

    fn normalize_recovered_video(
        path: &Path,
        label: &str,
        scratch: Option<&mut instant_scratch::ScratchDirectory>,
    ) -> Result<(), RecoveryError> {
        let normalized_path = path.with_extension("normalized.mp4");

        remux_file(path, &normalized_path).map_err(RecoveryError::VideoConcat)?;

        if let Some(directory) = scratch {
            directory.remove_intermediate(path)?;
            std::fs::rename(&normalized_path, path)?;
            directory.remember_output(path);
        } else {
            replace_file(&normalized_path, path)?;
        }

        Self::ensure_video_decodes(path, label)?;

        probe_video_seek_points(path, EXPORT_SEEK_PROBE_SAMPLE_COUNT).map_err(|e| {
            RecoveryError::UnplayableVideo(format!(
                "{label} video seek validation failed for {path:?}: {e}"
            ))
        })?;

        finalization_info!(
            "Finalized {} video validation passed after normalization",
            label
        );

        Ok(())
    }

    fn build_recovered_meta(
        recording: &IncompleteRecording,
        stand_ins: &[u32],
    ) -> Result<StudioRecordingMeta, RecoveryError> {
        let original_segments = match recording.meta.studio_meta() {
            Some(StudioRecordingMeta::MultipleSegments { inner, .. }) => Some(&inner.segments),
            _ => None,
        };

        let segments: Vec<MultipleSegment> = recording
            .recoverable_segments
            .iter()
            .map(|seg| {
                let segment_index = seg.index;
                let segment_base = format!("content/segments/segment-{segment_index}");
                let segment_dir = recording.project_path.join(&segment_base);

                let original_segment =
                    original_segments.and_then(|segs| segs.get(segment_index as usize));

                // Decoders number frames on this rate. The file's average rate
                // is far lower for a mostly static screen (11 fps for a 120 fps
                // capture), and on that coarse grid playback and export drop
                // every picture shorter than one step.
                let recorded_fps = |recorded: Option<u32>, track: &str| {
                    recorded
                        .filter(|fps| *fps > 0)
                        .or_else(|| get_video_base_fps(&segment_dir.join(track)))
                        .unwrap_or(30)
                };

                let cursor_path = segment_dir.join("cursor.json");
                let keyboard_path = {
                    let binary = segment_dir.join(cap_project::KEYBOARD_EVENTS_FILE_NAME);
                    if binary.exists() {
                        binary
                    } else {
                        segment_dir.join(cap_project::LEGACY_KEYBOARD_EVENTS_FILE_NAME)
                    }
                };

                let persisted = persisted_start_times(&segment_dir);
                let display_start_time = original_segment
                    .and_then(|s| s.display.start_time)
                    .or(persisted.map(|times| times.display));
                // A stand-in starts with the sound it runs under
                // (`sound_span`), not where the lost picture did.
                let display_start_time = if stand_ins.contains(&segment_index) {
                    Self::earliest_sound_start(
                        Self::recorded_sound_starts(&recording.meta, &segment_dir, segment_index),
                        [
                            seg.mic_fragments.is_some(),
                            seg.system_audio_fragments.is_some(),
                        ],
                    )
                    .or(display_start_time)
                } else {
                    display_start_time
                };

                let get_start_time_or_fallback = |original_time: Option<f64>| -> Option<f64> {
                    start_time_or_display_fallback(original_time, display_start_time)
                };

                MultipleSegment {
                    display: VideoMeta {
                        path: RelativePathBuf::from(format!("{segment_base}/display.mp4")),
                        fps: recorded_fps(original_segment.map(|s| s.display.fps), "display.mp4"),
                        start_time: display_start_time,
                        device_id: original_segment.and_then(|s| s.display.device_id.clone()),
                    },
                    camera: if seg.camera_fragments.is_some() {
                        Some(VideoMeta {
                            path: RelativePathBuf::from(format!("{segment_base}/camera.mp4")),
                            fps: recorded_fps(
                                original_segment
                                    .and_then(|s| s.camera.as_ref())
                                    .map(|c| c.fps),
                                "camera.mp4",
                            ),
                            start_time: get_start_time_or_fallback(
                                original_segment
                                    .and_then(|s| s.camera.as_ref())
                                    .and_then(|c| c.start_time)
                                    .or(persisted.and_then(|times| times.camera)),
                            ),
                            device_id: original_segment
                                .and_then(|s| s.camera.as_ref())
                                .and_then(|c| c.device_id.clone()),
                        })
                    } else {
                        None
                    },
                    mic: {
                        if seg.mic_fragments.is_some() {
                            Some(AudioMeta {
                                path: RelativePathBuf::from(format!(
                                    "{segment_base}/{}",
                                    finalized_audio_name(
                                        &segment_dir,
                                        "audio-input",
                                        seg.mic_fragments.as_deref().unwrap_or_default()
                                    )
                                )),
                                start_time: get_start_time_or_fallback(
                                    original_segment
                                        .and_then(|s| s.mic.as_ref())
                                        .and_then(|m| m.start_time)
                                        .or(persisted.and_then(|times| times.mic)),
                                ),
                                device_id: original_segment
                                    .and_then(|s| s.mic.as_ref())
                                    .and_then(|m| m.device_id.clone()),
                                gap_summary: None,
                                digital_silence_ms: original_segment
                                    .and_then(|s| s.mic.as_ref())
                                    .and_then(|m| m.digital_silence_ms),
                            })
                        } else {
                            None
                        }
                    },
                    system_audio: {
                        if seg.system_audio_fragments.is_some() {
                            Some(AudioMeta {
                                path: RelativePathBuf::from(format!(
                                    "{segment_base}/{}",
                                    finalized_audio_name(
                                        &segment_dir,
                                        "system_audio",
                                        seg.system_audio_fragments.as_deref().unwrap_or_default()
                                    )
                                )),
                                start_time: get_start_time_or_fallback(
                                    original_segment
                                        .and_then(|s| s.system_audio.as_ref())
                                        .and_then(|a| a.start_time)
                                        .or(persisted.and_then(|times| times.system_audio)),
                                ),
                                device_id: original_segment
                                    .and_then(|s| s.system_audio.as_ref())
                                    .and_then(|a| a.device_id.clone()),
                                gap_summary: None,
                                digital_silence_ms: None,
                            })
                        } else {
                            None
                        }
                    },
                    cursor: if cursor_path.exists() {
                        Some(RelativePathBuf::from(format!("{segment_base}/cursor.json")))
                    } else {
                        None
                    },
                    keyboard: if keyboard_path.exists() {
                        keyboard_path.file_name().map(|file_name| {
                            RelativePathBuf::from(format!(
                                "{segment_base}/{}",
                                file_name.to_string_lossy()
                            ))
                        })
                    } else {
                        None
                    },
                    display_notch: original_segment.and_then(|s| s.display_notch),
                    audio_only: original_segment.is_some_and(|s| s.audio_only),
                    cursor_shape_version: original_segment.and_then(|s| s.cursor_shape_version),
                }
            })
            .collect();

        let existing_cursors = Self::load_existing_cursors(&recording.project_path);

        Ok(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments,
                cursors: existing_cursors,
                status: Some(StudioRecordingStatus::Complete),
                cursor_shape_version: recording
                    .meta
                    .studio_meta()
                    .map_or(0, StudioRecordingMeta::cursor_shape_version),
                audio_only: recording
                    .meta
                    .studio_meta()
                    .is_some_and(StudioRecordingMeta::is_audio_only),
                blank: recording
                    .meta
                    .studio_meta()
                    .is_some_and(StudioRecordingMeta::is_blank),
            },
        })
    }

    fn remap_audio_edits(
        recording: &IncompleteRecording,
        timeline_segments: &[TimelineSegment],
        config: &mut ProjectConfiguration,
    ) -> Result<(), RecoveryError> {
        let recovered_index = |original| {
            recording
                .recoverable_segments
                .iter()
                .position(|segment| segment.index == original)
        };
        if let Some(saved) = &mut config.timeline {
            for clip in &mut saved.segments {
                let Some(index) = recovered_index(clip.recording_clip) else {
                    return Err(RecoveryError::Validation(
                        "Missing source for a saved audio clip".into(),
                    ));
                };
                clip.recording_clip = index as u32;
                clip.end = clip.end.min(timeline_segments[index].end);
                if clip.start >= clip.end {
                    return Err(RecoveryError::Validation(
                        "Saved audio clip is outside the recording".into(),
                    ));
                }
            }
        }
        let remap = |source: &mut u32| {
            let Some(index) = recovered_index(*source) else {
                return false;
            };
            *source = index as u32;
            true
        };
        let had_offsets = !config.clips.is_empty();
        config.clips.retain_mut(|clip| remap(&mut clip.index));
        // An empty list triggers automatic alignment on open, changing the saved cut.
        if had_offsets && config.clips.is_empty() {
            config.clips.push(cap_project::ClipConfiguration::default());
        }
        config
            .markers
            .retain_mut(|marker| remap(&mut marker.recording_clip));
        if let Some(captions) = &mut config.captions {
            captions
                .segments
                .retain_mut(|caption| caption.recording_clip.as_mut().is_none_or(remap));
        }
        Ok(())
    }

    fn create_project_config(
        recording: &IncompleteRecording,
        meta: &StudioRecordingMeta,
        purpose: RecoveryPurpose,
    ) -> Result<(), RecoveryError> {
        let StudioRecordingMeta::MultipleSegments { inner, .. } = meta else {
            return Ok(());
        };

        let timeline_segments: Vec<TimelineSegment> = inner
            .segments
            .iter()
            .enumerate()
            .filter_map(|(i, segment)| {
                let display_path = recording.project_path.join(segment.display.path.as_str());

                let duration = get_media_duration(&display_path)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or_else(|| {
                        let fps = segment.display.fps as f64;
                        if fps > 0.0 {
                            recording.estimated_duration.as_secs_f64()
                                / recording.recoverable_segments.len() as f64
                        } else {
                            5.0
                        }
                    });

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
            .collect();

        if timeline_segments.len() != inner.segments.len() || timeline_segments.is_empty() {
            warn!("No valid timeline segments could be created");
            return Err(RecoveryError::Validation(
                "No valid recovery timeline".into(),
            ));
        }

        let mut config = match ProjectConfiguration::load(&recording.project_path) {
            Ok(mut config) => {
                if recording.is_audio_only() {
                    Self::remap_audio_edits(recording, &timeline_segments, &mut config)?;
                }
                config
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ProjectConfiguration {
                markers: Self::recovered_markers(recording, inner, &timeline_segments),
                ..ProjectConfiguration::for_new_project()
            },
            Err(error) => return Err(error.into()),
        };

        if !recording.is_audio_only() || config.timeline.is_none() {
            config.timeline = Some(TimelineConfiguration {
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
        }

        config
            .write(&recording.project_path)
            .map_err(RecoveryError::Io)?;

        finalization_info!("{}", purpose.timeline_message());

        Ok(())
    }

    /// The markers a recording that never stopped left in its sidecar. Only a
    /// project without a config reads them: a normal stop already saved them
    /// into the config, and the user may have deleted them since.
    fn recovered_markers(
        recording: &IncompleteRecording,
        inner: &MultipleSegments,
        timeline_segments: &[TimelineSegment],
    ) -> Vec<cap_project::TimelineMarker> {
        let recorded = crate::markers::read_recorded_markers(&recording.project_path);
        if recorded.is_empty() {
            return Vec::new();
        }
        let clocks: Vec<_> = inner
            .segments
            .iter()
            .zip(timeline_segments)
            .map(|(segment, timeline)| crate::markers::MarkerSegmentClock {
                latest_start: segment.latest_start_time(),
                duration: timeline.end,
            })
            .collect();
        crate::markers::place_recorded_markers(&recorded, &clocks, |original| {
            recording
                .recoverable_segments
                .iter()
                .position(|segment| segment.index == original)
                .and_then(|position| u32::try_from(position).ok())
        })
    }

    fn load_existing_cursors(project_path: &Path) -> Cursors {
        let cursors_dir = project_path.join("content/cursors");
        if !cursors_dir.exists() {
            return Cursors::default();
        }

        if let Ok(meta) = RecordingMeta::load_for_project(project_path)
            && let Some(StudioRecordingMeta::MultipleSegments { inner, .. }) = meta.studio_meta()
            && !inner.cursors.is_empty()
        {
            return inner.cursors.clone();
        }

        Self::scan_cursor_images(&cursors_dir)
    }

    fn scan_cursor_images(cursors_dir: &Path) -> Cursors {
        let Ok(entries) = std::fs::read_dir(cursors_dir) else {
            return Cursors::default();
        };

        let mut cursors = std::collections::HashMap::new();

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map(|e| e == "png").unwrap_or(false)
                && let Some(file_name) = path.file_stem().and_then(|s| s.to_str())
                && let Some(id_str) = file_name.strip_prefix("cursor_")
                && let Some(full_file_name) = path.file_name().and_then(|n| n.to_str())
            {
                let relative_path = RelativePathBuf::from("content/cursors").join(full_file_name);

                cursors.insert(
                    id_str.to_string(),
                    cap_project::CursorMeta {
                        image_path: relative_path,
                        hotspot: cap_project::XY::new(0.0, 0.0),
                        shape: None,
                    },
                );

                finalization_info!(
                    "Loaded cursor {} from image file: {:?}",
                    id_str,
                    path.file_name()
                );
            }
        }

        if cursors.is_empty() {
            Cursors::default()
        } else {
            Cursors::Correct(cursors)
        }
    }

    pub fn discard(recording: &IncompleteRecording) -> std::io::Result<()> {
        warn!(
            "Discarding incomplete recording at {:?}",
            recording.project_path
        );
        std::fs::remove_dir_all(&recording.project_path)
    }

    pub fn mark_needs_remux(project_path: &Path) -> Result<(), RecoveryError> {
        let mut meta = RecordingMeta::load_for_project(project_path).map_err(|error| {
            RecoveryError::meta_save(
                project_path,
                either::Either::Right(std::io::Error::other(error.to_string())),
            )
        })?;

        if let RecordingMetaInner::Studio(studio) = &mut meta.inner
            && let StudioRecordingMeta::MultipleSegments { inner, .. } = studio.as_mut()
        {
            inner.status = Some(StudioRecordingStatus::NeedsRemux);
            meta.save_for_project()
                .map_err(|error| RecoveryError::meta_save(project_path, error))?;
        }

        Ok(())
    }

    fn mark_unrecoverable(project_path: &Path, meta: &RecordingMeta) {
        let mut updated_meta = meta.clone();

        let status_updated = match &mut updated_meta.inner {
            RecordingMetaInner::Studio(studio) => {
                if let StudioRecordingMeta::MultipleSegments { inner, .. } = studio.as_mut() {
                    if matches!(inner.status, Some(StudioRecordingStatus::Failed { .. })) {
                        debug!(
                            "Recording already failed before startup cleanup, preserving original status: {:?}",
                            project_path
                        );
                        return;
                    }

                    inner.status = Some(StudioRecordingStatus::Failed {
                        error: "No recoverable segments found".to_string(),
                    });
                    true
                } else {
                    false
                }
            }
            _ => false,
        };

        if status_updated {
            if let Err(e) = updated_meta.save_for_project() {
                warn!(
                    "Failed to mark recording as unrecoverable at {:?}: {}",
                    project_path, e
                );
            } else {
                debug!(
                    "Marked stale recording as failed because no media fragments were present: {:?}",
                    project_path
                );
            }
        }
    }
}

fn create_private_recovery_dir(path: &Path) -> std::io::Result<()> {
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(path)
}

fn recovery_child_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let child = Path::new(name);
    if child.as_os_str().is_empty()
        || !child
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(dir.join(child))
}

const MIN_VALID_TMP_SIZE: u64 = 100;

struct PendingFragment {
    final_path: PathBuf,
    corrupt_marker: PathBuf,
    length: u64,
}

fn invalid_declared_fragment(path: &Path) -> RecoveryError {
    RecoveryError::Validation(format!(
        "Invalid declared complete fragment: {}",
        path.display()
    ))
}

fn fragment_index_with_suffix(name: &str, suffix: &str) -> Option<u64> {
    name.strip_prefix("segment_")?
        .strip_suffix(suffix)?
        .parse()
        .ok()
}

/// Whether recovery would still use media recorded after `first_torn`: a later
/// complete or salvageable pending fragment, a later respawned muxer
/// directory, or a later recording segment. Skipping the torn run would then
/// cut a hole in the middle of the recording instead of trimming its end.
fn media_follows_torn_fragment(
    dir: &Path,
    first_torn: &Path,
    recover_complete_prefixes: bool,
) -> bool {
    let Some(torn_index) = first_torn
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| fragment_index_with_suffix(name, ".m4s"))
    else {
        return true;
    };
    let later_fragment = fragment_entries(dir).any(|(path, name)| {
        if let Some(index) = fragment_index_with_suffix(&name, ".m4s") {
            index > torn_index && RecoveryManager::is_m4s_complete(&path)
        } else {
            fragment_index_with_suffix(&name, ".m4s.tmp").is_some_and(|index| {
                index > torn_index && is_salvageable_pending(dir, &path, recover_complete_prefixes)
            })
        }
    });
    if later_fragment {
        return true;
    }
    let track_dir = match respawn_directory_index(dir) {
        None => {
            if !RecoveryManager::respawn_directories(dir).is_empty() {
                return true;
            }
            dir
        }
        Some(current) => {
            let (Some(current), Some(track_dir)) = (current, dir.parent()) else {
                return true;
            };
            if RecoveryManager::respawn_directories(track_dir)
                .iter()
                .any(|(index, _)| *index > current)
            {
                return true;
            }
            track_dir
        }
    };
    later_recording_segment_has_media(track_dir, recover_complete_prefixes)
}

/// `Some` for a respawned muxer directory, holding its index when it parses.
fn respawn_directory_index(dir: &Path) -> Option<Option<u32>> {
    let index = dir.file_name()?.to_str()?.strip_prefix("respawn-")?;
    Some(index.parse().ok())
}

fn fragment_entries(dir: &Path) -> impl Iterator<Item = (PathBuf, String)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_owned();
            Some((path, name))
        })
}

/// Whether `rescue_pending_tmp_fragments`, which runs after validation, turns
/// this file into a fragment recovery uses.
fn is_salvageable_pending(dir: &Path, path: &Path, recover_complete_prefixes: bool) -> bool {
    let init = dir.join("init.mp4");
    RecoveryManager::pending_fragment_to_rescue(dir, path, recover_complete_prefixes).is_some()
        && init.is_file()
        && read_fragment_prefix(&init, path).is_ok()
        && (recover_complete_prefixes || tail_is_complete(path).unwrap_or(false))
}

fn has_salvageable_pending(dir: &Path, recover_complete_prefixes: bool) -> bool {
    std::iter::once(dir.to_path_buf())
        .chain(
            RecoveryManager::respawn_directories(dir)
                .into_iter()
                .map(|(_, directory)| directory),
        )
        .any(|directory| {
            fragment_entries(&directory).any(|(path, name)| {
                fragment_index_with_suffix(&name, ".m4s.tmp").is_some()
                    && is_salvageable_pending(&directory, &path, recover_complete_prefixes)
            })
        })
}

/// A later segment only counts when recovery would use something from it, so
/// the empty residue of an interrupted resume does not block trimming.
fn later_recording_segment_has_media(track_dir: &Path, recover_complete_prefixes: bool) -> bool {
    let segment_index = |path: &Path| {
        path.file_name()?
            .to_str()?
            .strip_prefix("segment-")?
            .parse::<u64>()
            .ok()
    };
    let Some(segment) = track_dir.parent() else {
        return false;
    };
    let (Some(current), Some(root)) = (segment_index(segment), segment.parent()) else {
        return false;
    };
    fragment_entries(root).any(|(path, _)| {
        segment_index(&path).is_some_and(|index| index > current)
            && (RecoveryManager::segment_holds_recoverable_media(&path)
                || ["display", "camera"].iter().any(|track| {
                    has_salvageable_pending(&path.join(track), recover_complete_prefixes)
                }))
    })
}

/// `recover_complete_prefixes` matches the pending-fragment rescue that runs
/// after validation, so a torn tail is only skipped when nothing it would
/// rescue follows.
fn validate_recovery_manifests(
    dir: &Path,
    recover_complete_prefixes: bool,
) -> Result<(), RecoveryError> {
    collect_torn_tails(dir, recover_complete_prefixes, &mut Vec::new())
}

fn collect_torn_tails(
    dir: &Path,
    recover_complete_prefixes: bool,
    omitted: &mut Vec<PathBuf>,
) -> Result<(), RecoveryError> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_torn_tails(&path, recover_complete_prefixes, omitted)?;
        } else if path.file_name().is_some_and(|name| name == "manifest.json") {
            let raw = std::fs::read(&path)?;
            let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(&raw) else {
                continue;
            };
            let parent = path
                .parent()
                .ok_or_else(|| RecoveryError::Validation("Manifest has no parent".into()))?;
            if let Some(init) = manifest
                .get("init_segment")
                .and_then(serde_json::Value::as_str)
            {
                let init = recovery_child_path(parent, init)
                    .ok_or_else(|| RecoveryError::Validation("Invalid init path".into()))?;
                if !init.is_file() {
                    return Err(RecoveryError::Validation(
                        "Missing declared init segment".into(),
                    ));
                }
            }
            // A power loss can keep the fsynced manifest while dropping the
            // unflushed bytes of the newest M4S fragments, so only a torn run
            // at the very end of the recording is skipped; anything with
            // recoverable media after it is still a hard failure. A respawned
            // muxer's fragments are collected without its manifest, so there
            // only fragments that collection skips may be torn.
            let respawned = respawn_directory_index(parent).is_some();
            let mut torn_tail: Option<PathBuf> = None;
            for fragment in manifest
                .get("segments")
                .or_else(|| manifest.get("fragments"))
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(name) = fragment.get("path").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let path = recovery_child_path(parent, name).ok_or_else(|| {
                    RecoveryError::Validation("Invalid manifest fragment path".into())
                })?;
                if fragment
                    .get("is_complete")
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
                {
                    continue;
                }
                let is_m4s = path.extension().is_some_and(|ext| ext == "m4s");
                let metadata = match path.symlink_metadata() {
                    Ok(metadata) => Some(metadata),
                    Err(error) if is_m4s && error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error.into()),
                };
                if metadata
                    .as_ref()
                    .is_some_and(|metadata| !metadata.is_file())
                {
                    return Err(invalid_declared_fragment(&path));
                }
                let torn = metadata.is_none_or(|metadata| {
                    fragment
                        .get("file_size")
                        .and_then(serde_json::Value::as_u64)
                        .is_some_and(|size| size != metadata.len())
                        || (is_m4s && !RecoveryManager::is_m4s_complete(&path))
                });
                if !torn {
                    if let Some(earlier) = &torn_tail {
                        return Err(invalid_declared_fragment(earlier));
                    }
                } else if is_m4s && !(respawned && RecoveryManager::is_m4s_complete(&path)) {
                    omitted.push(path.clone());
                    torn_tail.get_or_insert(path);
                } else {
                    return Err(invalid_declared_fragment(&path));
                }
            }
            if let Some(first) = torn_tail {
                if media_follows_torn_fragment(parent, &first, recover_complete_prefixes) {
                    return Err(invalid_declared_fragment(&first));
                }
                warn!(
                    "Skipping torn trailing fragments from {} after an interrupted write",
                    first.display()
                );
            }
        }
    }
    Ok(())
}

fn validate_recovery_video_inputs(
    fragments: &[PathBuf],
    init: Option<&Path>,
    workspace: &Path,
    video_validation: VideoValidation,
) -> Result<(), RecoveryError> {
    validate_recovery_track_inputs(
        fragments,
        init,
        workspace,
        ffmpeg::media::Type::Video,
        video_validation,
    )
}

fn legacy_omitted_tracks(
    meta: &RecordingMeta,
    project_path: &Path,
) -> Result<Vec<(usize, &'static str)>, RecoveryError> {
    let raw = match std::fs::read(project_path.join("recording-diagnostics.json")) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let diagnostics = serde_json::from_slice(&raw)?;
    Ok(meta
        .studio_meta()
        .and_then(|studio| studio.legacy_omitted_track_failures(&diagnostics))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(index, track)| {
            let name = match track {
                "microphone" => "audio-input",
                "camera" => "camera",
                "systemAudio" => "system_audio",
                _ => return None,
            };
            Some((index, name))
        })
        .collect())
}

fn validate_recovery_track_inputs(
    fragments: &[PathBuf],
    init: Option<&Path>,
    _workspace: &Path,
    kind: ffmpeg::media::Type,
    video_validation: VideoValidation,
) -> Result<(), RecoveryError> {
    if fragments.is_empty() {
        return Err(RecoveryError::NoRecoverableSegments);
    }
    if let Some(init) = init {
        let validate = |selected: &[&Path]| -> Result<(), RecoveryError> {
            let paths = std::iter::once(init)
                .chain(selected.iter().copied())
                .collect::<Vec<_>>();
            validate_segmented_recovery_track(&paths, kind, video_validation)
        };
        match video_validation {
            VideoValidation::Full => {
                let all = fragments.iter().map(PathBuf::as_path).collect::<Vec<_>>();
                validate(&all)?;
            }
            VideoValidation::Bounded => {
                if fragments.len() <= 2 {
                    for fragment in fragments {
                        validate(&[fragment.as_path()])?;
                    }
                } else {
                    let middle = fragments.len() / 2;
                    let mut sampled = vec![0, middle, fragments.len() - 1];
                    sampled.sort_unstable();
                    sampled.dedup();
                    for index in sampled {
                        validate(&[fragments[index].as_path()])?;
                    }
                }
            }
        }
    } else {
        match video_validation {
            VideoValidation::Full => {
                for path in fragments {
                    validate_recovery_track(path, kind, video_validation)?;
                }
            }
            VideoValidation::Bounded => {
                if fragments.len() <= 2 {
                    for path in fragments {
                        validate_recovery_track(path, kind, video_validation)?;
                    }
                } else {
                    let middle = fragments.len() / 2;
                    let mut sampled = vec![0, middle, fragments.len() - 1];
                    sampled.sort_unstable();
                    sampled.dedup();
                    for index in sampled {
                        validate_recovery_track(&fragments[index], kind, video_validation)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_segmented_recovery_track(
    paths: &[&Path],
    kind: ffmpeg::media::Type,
    video_validation: VideoValidation,
) -> Result<(), RecoveryError> {
    let label = paths.first().map_or_else(
        || "segmented track".to_string(),
        |path| path.display().to_string(),
    );
    let validate = || -> Result<(), String> {
        let mut segmented = cap_enc_ffmpeg::SegmentedInput::open(paths.iter().copied())
            .map_err(|error| error.to_string())?;
        let (index, context, duration_us) = {
            let input = segmented.input();
            let stream = input
                .streams()
                .best(kind)
                .ok_or_else(|| format!("Missing {kind:?} stream"))?;
            let context = ffmpeg::codec::Context::from_parameters(stream.parameters())
                .map_err(|error| error.to_string())?;
            (stream.index(), context, input.duration())
        };
        let codec =
            ffmpeg::decoder::find(context.id()).ok_or_else(|| "Decoder unavailable".to_string())?;
        let mut context = context;
        if kind == ffmpeg::media::Type::Video && video_validation == VideoValidation::Full {
            context.set_threading(ffmpeg::threading::Config {
                kind: ffmpeg::threading::Type::Frame,
                count: full_validation_decode_threads(),
            });
        }
        let mut decoder = context.decoder();
        decoder.check(ffmpeg::codec::decoder::Check::EXPLODE | ffmpeg::codec::decoder::Check::CRC);
        let mut decoder = decoder.open_as(codec).map_err(|error| error.to_string())?;
        let mut frame = unsafe { ffmpeg::Frame::empty() };
        let mut decoded = false;
        let bounded = video_validation == VideoValidation::Bounded;
        let packet_limit = match kind {
            ffmpeg::media::Type::Video => 256,
            _ => 512,
        };
        let mut attempts = 0usize;
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match segmented.read_packet(&mut packet) {
                Ok(()) => {}
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => {
                    return Err(segmented
                        .io_error()
                        .map_or_else(|| error.to_string(), ToString::to_string));
                }
            }
            if packet.stream() != index {
                continue;
            }
            if packet.is_corrupt() {
                return Err("Corrupt packet".into());
            }
            attempts += 1;
            if decoded && bounded {
                continue;
            }
            match decoder.send_packet(&packet) {
                Ok(()) => {}
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {}
                Err(error) => return Err(error.to_string()),
            }
            loop {
                match decoder.receive_frame(&mut frame) {
                    Ok(()) if !frame.is_corrupt() => decoded = true,
                    Ok(()) => return Err("Corrupt decoded frame".into()),
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                    Err(ffmpeg::Error::Eof) => break,
                    Err(error) => return Err(error.to_string()),
                }
            }
            if bounded && decoded {
                break;
            }
            if bounded && attempts >= packet_limit {
                return Err(format!(
                    "No decodable frames found within {packet_limit} packets"
                ));
            }
        }
        if !decoded && bounded {
            decoder.send_eof().map_err(|error| error.to_string())?;
            match decoder.receive_frame(&mut frame) {
                Ok(()) if !frame.is_corrupt() => decoded = true,
                Ok(()) => return Err("Corrupt decoded frame".into()),
                Err(ffmpeg::Error::Eof) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        if !bounded {
            decoder.send_eof().map_err(|error| error.to_string())?;
            loop {
                match decoder.receive_frame(&mut frame) {
                    Ok(()) if !frame.is_corrupt() => decoded = true,
                    Ok(()) => return Err("Corrupt decoded frame".into()),
                    Err(ffmpeg::Error::Eof) => break,
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        if !decoded {
            return Err("Track contains no decoded frames".into());
        }
        if bounded && duration_us > 4_000_000 {
            let target_us = duration_us.saturating_sub(2_000_000);
            let target = ffmpeg::rescale::Rescale::rescale(
                &target_us,
                (1, 1_000_000),
                ffmpeg::rescale::TIME_BASE,
            );
            decoder.flush();
            segmented
                .seek(target)
                .map_err(|error| format!("Failed to seek near track end: {error}"))?;
            let mut tail_decoded = false;
            let mut attempts = 0usize;
            while attempts < packet_limit {
                let mut packet = ffmpeg::Packet::empty();
                match segmented.read_packet(&mut packet) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Eof) => break,
                    Err(error) => {
                        return Err(segmented
                            .io_error()
                            .map_or_else(|| error.to_string(), ToString::to_string));
                    }
                }
                if packet.stream() != index {
                    continue;
                }
                if packet.is_corrupt() {
                    return Err("Corrupt packet".into());
                }
                attempts += 1;
                match decoder.send_packet(&packet) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {}
                    Err(error) => return Err(error.to_string()),
                }
                match decoder.receive_frame(&mut frame) {
                    Ok(()) if !frame.is_corrupt() => tail_decoded = true,
                    Ok(()) => return Err("Corrupt decoded frame".into()),
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {}
                    Err(ffmpeg::Error::Eof) => {}
                    Err(error) => return Err(error.to_string()),
                }
                if tail_decoded {
                    break;
                }
            }
            if !tail_decoded {
                return Err("No decodable frames found near track end".into());
            }
        }
        Ok(())
    };
    validate().map_err(|error| RecoveryError::Validation(format!("{label}: {error}")))
}

/// Salvage moves the failure evidence aside while it holds the recovery lock,
/// so a project published `Complete` never keeps a sidecar that would block the
/// editor, and a salvage that fails puts it back before the lock is released.
#[derive(Default)]
struct RetiredDiagnostics(Option<PathBuf>);

impl RetiredDiagnostics {
    fn retire(project: &Path) -> Result<Self, RecoveryError> {
        match std::fs::rename(
            project.join("recording-diagnostics.json"),
            project.join(RECOVERED_DIAGNOSTICS_FILE),
        ) {
            Ok(()) => Ok(Self(Some(project.to_path_buf()))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self(None)),
            Err(error) => Err(error.into()),
        }
    }

    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for RetiredDiagnostics {
    fn drop(&mut self) {
        if let Some(project) = self.0.take()
            && let Err(error) = std::fs::rename(
                project.join(RECOVERED_DIAGNOSTICS_FILE),
                project.join("recording-diagnostics.json"),
            )
        {
            warn!(%error, path = %project.display(), "Could not restore recording diagnostics after a failed salvage");
        }
    }
}

const RECOVERY_INPUTS: [&str; 4] = [
    "content",
    "recording-meta.json",
    "project-config.json",
    "recording-diagnostics.json",
];

enum HeldRecoveryLock {
    Owned { _lock: RecoveryLock },
    Shared(Arc<PreparingRecoveryLock>),
}

impl HeldRecoveryLock {
    fn new(lock: RecoveryLock, preparing: bool) -> Self {
        if preparing {
            let lock = retirement::RecoveryLease::new(lock);
            Self::Shared(Arc::new(lock))
        } else {
            Self::Owned { _lock: lock }
        }
    }
}

fn prepare_studio_source(
    recording: &IncompleteRecording,
    preparing: Option<&mut PreparingStudioJob>,
    lock: &HeldRecoveryLock,
) -> Option<RelocatableSource> {
    let job = preparing?;
    let HeldRecoveryLock::Shared(lock) = lock else {
        job.unavailable("The finalizer does not own a preparing source lease".into());
        return None;
    };
    let projected = job
        .claimed()
        .ok_or_else(|| "The stopped recording was already claimed".to_string())
        .and_then(|claim| preparing_projection::project(recording, claim))
        .and_then(|projection| {
            let source = RelocatableSource::new_with_owner(
                recording.project_path.join("content/segments"),
                lock.clone(),
            )
            .map_err(|error| error.to_string())?;
            Ok((source, projection))
        });
    match projected {
        Ok((source, projection)) => job.publish(source.clone(), projection).then_some(source),
        Err(error) => {
            job.unavailable(error);
            None
        }
    }
}

struct SalvageDirectory(std::fs::File);

impl SalvageDirectory {
    fn pin(output: &Path) -> std::io::Result<Self> {
        let parent = output
            .parent()
            .filter(|parent| {
                parent.file_name().is_some_and(|name| name == "content")
                    && output.file_name().is_some_and(|name| name == "output.mp4")
            })
            .ok_or_else(|| std::io::Error::other("Invalid Instant salvage path"))?;
        Self::open(parent)
    }

    fn open(parent: &Path) -> std::io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(
                libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            const FILE_SHARE_READ_WRITE: u32 = 0x0000_0003;
            options
                .share_mode(FILE_SHARE_READ_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let handle = options.open(parent)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || reject_recovery_link(&metadata).is_err() {
            return Err(std::io::Error::other("Invalid Instant salvage directory"));
        }
        Ok(Self(handle))
    }

    fn require_directory(&self, path: &Path) -> std::io::Result<()> {
        if Self::identity(&Self::open(path)?.0)? != Self::identity(&self.0)? {
            return Err(std::io::Error::other("Instant recovery directory changed"));
        }
        Ok(())
    }

    fn require_same_file(
        current: &std::fs::File,
        validated: &std::fs::File,
    ) -> Result<(), RecoveryError> {
        if Self::identity(current)? != Self::identity(validated)? {
            return Err(RecoveryError::Validation(
                "Validated Instant output was replaced".into(),
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn identity(file: &std::fs::File) -> std::io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    #[cfg(windows)]
    fn identity(file: &std::fs::File) -> std::io::Result<(u32, u32, u32)> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
            .map_err(std::io::Error::other)?;
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }

    fn publish(&self, source: &Path, output: &Path) -> std::io::Result<()> {
        let source_dir = Self::pin(source)?;
        let staged = open_recovery_publication_file(source)?;
        if Self::identity(&Self::pin(output)?.0)? != Self::identity(&self.0)? {
            return Err(std::io::Error::other("Instant salvage destination changed"));
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let src = source_dir.0.as_raw_fd();
            let dst = self.0.as_raw_fd();
            let name = c"output.mp4".as_ptr();
            #[cfg(target_os = "macos")]
            let result = unsafe { libc::renameatx_np(src, name, dst, name, libc::RENAME_EXCL) };
            #[cfg(target_os = "linux")]
            let result = unsafe { libc::renameat2(src, name, dst, name, libc::RENAME_NOREPLACE) };
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let result = unsafe { libc::linkat(src, name, dst, name, 0) };
            if result != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        #[cfg(windows)]
        {
            prefix::publish(source, output)?;
            drop(source_dir);
        }
        let published = open_recovery_publication_file(output)?;
        if Self::identity(&published)? != Self::identity(&staged)?
            || Self::identity(&Self::pin(output)?.0)? != Self::identity(&self.0)?
        {
            return Err(std::io::Error::other("Instant salvage publication changed"));
        }
        Ok(())
    }
}

struct RecoveryLock {
    _file: Option<std::fs::File>,
    #[cfg(unix)]
    owner_pid: libc::pid_t,
    _recording: recording_lock::RecordingProbe,
}

impl RecoveryLock {
    fn acquire_for_open(project: &Path, allow_read_only: bool) -> Result<Self, RecoveryError> {
        let root = recovery_root(project)?;
        if completed_without_pending_recovery(&root)? {
            // Stop can save Complete before it finishes writing the edit. Keep both locks.
            let lock = Self::lock(&root, allow_read_only)?;
            if completed_without_pending_recovery(&root)? {
                return Ok(lock);
            }
        }
        Self::acquire(project)
    }

    fn acquire(project: &Path) -> Result<Self, RecoveryError> {
        Self::acquire_with(project, reconcile_recovery_publication)
    }

    fn acquire_for_preparing_preview(project: &Path) -> Result<Self, RecoveryError> {
        Self::acquire_with(project, |project| {
            match project.join(RECOVERY_PUBLICATION).symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
                Ok(_) => Err(RecoveryError::Validation(
                    "Interrupted publication must be reconciled after preparing preview readers stop"
                        .into(),
                )),
            }
        })
    }

    fn acquire_with(
        project: &Path,
        reconcile: impl FnOnce(&Path) -> Result<(), RecoveryError>,
    ) -> Result<Self, RecoveryError> {
        validate_recovery_paths(project)?;
        let lock = Self::lock(project, false)?;
        if let Err(error) = reconcile(project) {
            warn!(path = %project.display(), %error, "Interrupted recovery publication requires attention; all files retained");
            return Err(error);
        }
        Ok(lock)
    }

    fn lock(project: &Path, allow_read_only: bool) -> Result<Self, RecoveryError> {
        let recording = recording_lock::probe(project)?;
        let path = project.join(".recovery.lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let guard = |file| Self {
            _file: file,
            #[cfg(unix)]
            owner_pid: unsafe { libc::getpid() },
            _recording: recording,
        };
        let file = match options.open(&path) {
            Err(error)
                if allow_read_only
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::PermissionDenied
                            | std::io::ErrorKind::ReadOnlyFilesystem
                    ) =>
            {
                match options.write(false).create(false).open(&path) {
                    Err(error)
                        if error.kind() == std::io::ErrorKind::NotFound
                            && matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        return Ok(guard(None));
                    }
                    result => result?,
                }
            }
            result => result?,
        };
        let metadata = file.metadata()?;
        reject_recovery_link(&metadata)?;
        #[cfg(windows)]
        require_single_link(&file)?;
        if !metadata.is_file() || metadata.len() != 0 {
            return Err(RecoveryError::Validation(
                "Invalid recovery lock file".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 || metadata.uid() != unsafe { libc::geteuid() } {
                return Err(RecoveryError::Validation(
                    "Recovery lock is not exclusively owned".into(),
                ));
            }
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        Ok(guard(Some(file)))
    }
}

impl RecoveryLock {
    /// Whether this process took the lock: on unix a forked child inherits the
    /// descriptor but not the lock's ownership. Windows has no fork.
    fn owned_by_this_process(&self) -> bool {
        #[cfg(unix)]
        {
            self.owner_pid == unsafe { libc::getpid() }
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

#[cfg(unix)]
impl Drop for RecoveryLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;

        // CLOEXEC still leaves a fork-to-exec window that can outlive this guard.
        if self.owner_pid == unsafe { libc::getpid() }
            && let Some(file) = &self._file
            && unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) } != 0
        {
            warn!(error = %std::io::Error::last_os_error(), "Failed to release recovery lock");
        }
    }
}

fn validate_recovery_track_paths(studio: &StudioRecordingMeta) -> Result<(), RecoveryError> {
    let StudioRecordingMeta::MultipleSegments { inner } = studio else {
        return Ok(());
    };
    if matches!(studio.status(), StudioRecordingStatus::Complete) {
        return Ok(());
    }
    for segment in &inner.segments {
        for path in [
            Some(&segment.display.path),
            segment.camera.as_ref().map(|track| &track.path),
            segment.mic.as_ref().map(|track| &track.path),
            segment.system_audio.as_ref().map(|track| &track.path),
            segment.cursor.as_ref(),
            segment.keyboard.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let path = path.as_str();
            if !path.starts_with("content/")
                || path.contains(':')
                || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(RecoveryError::Validation(
                    "Invalid recording track path".into(),
                ));
            }
        }
    }
    Ok(())
}

fn is_recovery_workspace(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(".recovery-"))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

fn completed_without_pending_recovery(project: &Path) -> Result<bool, RecoveryError> {
    let Ok(meta) = RecordingMeta::load_for_project(project) else {
        return Ok(false);
    };
    if !matches!(project.join(RECOVERY_PUBLICATION).symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(false);
    }
    match &meta.inner {
        RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Complete { .. }) => {
            return Ok(true);
        }
        RecordingMetaInner::Studio(studio)
            if matches!(studio.status(), StudioRecordingStatus::Complete) => {}
        _ => return Ok(false),
    }
    for entry in std::fs::read_dir(project)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(".recovery-")
            && !project.join("content/segments").try_exists()?
        {
            return Ok(false);
        }
        if !is_recovery_workspace(&name)
            || !entry.file_type()?.is_dir()
            || !entry.path().join("original-segments").try_exists()?
        {
            continue;
        }
        let Ok(original) =
            open_recovery_publication_file(&entry.path().join("original-recording-meta.json"))
        else {
            continue;
        };
        let Ok(original) = serde_json::from_reader::<_, serde_json::Value>(original) else {
            continue;
        };
        // A legacy backup can only restore a completed project if its metadata still matches.
        if original
            == serde_json::from_slice::<serde_json::Value>(&std::fs::read(
                project.join("recording-meta.json"),
            )?)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn require_private_file(path: &Path, metadata: &std::fs::Metadata) -> Result<(), RecoveryError> {
    reject_recovery_link(metadata)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(RecoveryError::Validation(format!(
                "Multiple links to {}",
                path.display()
            )));
        }
    }
    #[cfg(windows)]
    require_single_link(&open_recovery_publication_file(path)?)?;
    Ok(())
}

fn recovery_root(project: &Path) -> Result<PathBuf, RecoveryError> {
    let absolute = std::path::absolute(project)?;
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        return Err(RecoveryError::Validation(
            "Invalid project directory".into(),
        ));
    };
    let root = parent.canonicalize()?.join(name);
    let metadata = root.symlink_metadata()?;
    reject_recovery_link(&metadata)?;
    if !metadata.is_dir() {
        return Err(RecoveryError::Validation(
            "Invalid project directory".into(),
        ));
    }
    Ok(root)
}

fn validate_destinations(directory: &Path, files: &[&str]) -> Result<(), RecoveryError> {
    match directory.symlink_metadata() {
        Ok(metadata) => {
            reject_recovery_link(&metadata)?;
            if !metadata.is_dir() {
                return Err(RecoveryError::Validation(
                    "Invalid recording destination".into(),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    for file in files {
        let path = directory.join(file);
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => require_private_file(&path, &metadata)?,
            Ok(_) => {
                return Err(RecoveryError::Validation(
                    "Invalid recording destination".into(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub fn validate_recording_thumbnail(project: &Path) -> Result<(), RecoveryError> {
    validate_destinations(
        &recovery_root(project)?.join("screenshots"),
        &["display.jpg"],
    )
}

pub fn validate_recovery_paths(project: &Path) -> Result<(), RecoveryError> {
    let project = recovery_root(project)?;
    validate_destinations(&project.join("screenshots"), &["display.jpg"])?;
    validate_destinations(
        &project.join("output"),
        &["result.mp4", "result.gif", "result.mov"],
    )?;
    validate_destinations(
        &project.join("output/tracks"),
        &[
            "Screen.mp4",
            "Camera.mp4",
            "Microphone.wav",
            "System audio.wav",
        ],
    )?;
    let mut pending = Vec::new();
    for name in RECOVERY_INPUTS
        .into_iter()
        .chain([RECOVERED_DIAGNOSTICS_FILE, RECOVERY_PUBLICATION])
    {
        let path = project.join(name);
        match path.symlink_metadata() {
            Ok(metadata) => {
                reject_recovery_link(&metadata)?;
                if (name == "content") != metadata.is_dir()
                    || (!metadata.is_dir() && !metadata.is_file())
                {
                    return Err(RecoveryError::Validation(
                        "Invalid recovery input type".into(),
                    ));
                }
                pending.push((path, metadata));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    for entry in std::fs::read_dir(&project)? {
        let entry = entry?;
        if is_recovery_workspace(&entry.file_name()) {
            pending.push((entry.path(), entry.metadata()?));
        }
    }
    if let Ok(meta) = RecordingMeta::load_for_project(&project)
        && let Some(studio) = meta.studio_meta()
    {
        validate_recovery_track_paths(studio)?;
    }
    while let Some((path, metadata)) = pending.pop() {
        reject_recovery_link(&metadata)?;
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                pending.push((entry.path(), entry.metadata()?));
            }
        } else if !metadata.is_file() {
            return Err(RecoveryError::Validation("Invalid recovery file".into()));
        } else if path.parent() == Some(project.as_path())
            || path
                .file_name()
                .is_some_and(|name| name == "display.standin.mp4")
        {
            require_private_file(&path, &metadata)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn require_single_link(file: &std::fs::File) -> Result<(), RecoveryError> {
    windows_links::check_file(file).map_err(|error| {
        if error.kind() != std::io::ErrorKind::InvalidData {
            return RecoveryError::Io(error);
        }
        RecoveryError::Validation(format!(
            "{error}. Copy the whole .cap folder to a local drive and recover the copy."
        ))
    })
}

fn reject_recovery_link(metadata: &std::fs::Metadata) -> Result<(), RecoveryError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(RecoveryError::Validation(
                "Recovery input is a reparse point".into(),
            ));
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(RecoveryError::Validation(
            "Recovery input is a symbolic link".into(),
        ));
    }
    Ok(())
}

/// On exFAT/FAT volumes macOS keeps each file's extended attributes (every
/// file Cap writes gets `com.apple.provenance`) in a visible `._<name>`
/// AppleDouble sibling, and creates the destination's own sibling as soon as a
/// copy creates `<name>`. Copying the source's sibling then fails with EEXIST,
/// every time: https://github.com/CapSoftware/Cap/issues/2386. Cap never
/// writes `._` names, so these entries are filesystem bookkeeping, not
/// recording data.
pub(crate) fn is_apple_double(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"._")
}

fn copy_recovery_input(source: &Path, destination: &Path) -> Result<(), RecoveryError> {
    copy_recovery_input_with_durability(source, destination, RecoveryCopyDurability::Durable)
}

fn copy_recovery_input_with_durability(
    source: &Path,
    destination: &Path,
    durability: RecoveryCopyDurability,
) -> Result<(), RecoveryError> {
    let metadata = source.symlink_metadata()?;
    reject_recovery_link(&metadata)?;
    if metadata.is_dir() {
        std::fs::create_dir(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            if is_apple_double(&entry.file_name()) {
                continue;
            }
            copy_recovery_input_with_durability(
                &entry.path(),
                &destination.join(entry.file_name()),
                durability,
            )?;
        }
    } else if metadata.is_file() {
        copy_recovery_regular_file(source, destination, durability)?;
    } else {
        return Err(RecoveryError::Validation(format!(
            "Unsupported recovery input: {}",
            source.display()
        )));
    }
    Ok(())
}

fn copy_recovery_regular_file(
    source: &Path,
    destination: &Path,
    durability: RecoveryCopyDurability,
) -> Result<(), RecoveryError> {
    let mut input = std::fs::File::open(source)?;
    let source_bytes = input.metadata()?.len();
    #[cfg(target_os = "macos")]
    if clone_recovery_file(&input, destination) {
        if durability == RecoveryCopyDurability::Durable {
            std::fs::File::open(destination)?.sync_all()?;
        }
        COPIED_FILES.fetch_add(1, Ordering::Relaxed);
        COPIED_BYTES.fetch_add(source_bytes, Ordering::Relaxed);
        return Ok(());
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    std::io::copy(&mut input, &mut output)?;
    if durability == RecoveryCopyDurability::Durable {
        output.sync_all()?;
    }
    COPIED_FILES.fetch_add(1, Ordering::Relaxed);
    COPIED_BYTES.fetch_add(source_bytes, Ordering::Relaxed);
    Ok(())
}

/// Stages a finalization tree without copying media bytes: immutable track
/// files are hard-linked to the locked originals, while small metadata and
/// cursor files are copied because finalization rewrites them. The publication
/// journal still swaps the staged tree in and keeps the originals as its
/// rollback backup.
fn stage_recovery_file(
    source: &Path,
    destination: &Path,
    len: u64,
    durability: RecoveryCopyDurability,
) -> Result<(), RecoveryError> {
    if !recovery_content_hashed(source, len) {
        match std::fs::hard_link(source, destination) {
            Ok(()) => {
                HARDLINKED_FILES.fetch_add(1, Ordering::Relaxed);
                HARDLINKED_BYTES.fetch_add(len, Ordering::Relaxed);
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(error.into());
            }
            Err(_) => {}
        }
    }
    copy_recovery_regular_file(source, destination, durability)
}

fn stage_recovery_input_with_durability(
    source: &Path,
    destination: &Path,
    durability: RecoveryCopyDurability,
) -> Result<(), RecoveryError> {
    let metadata = source.symlink_metadata()?;
    reject_recovery_link(&metadata)?;
    if metadata.is_dir() {
        std::fs::create_dir(destination)?;
        let mut files = Vec::new();
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            if is_apple_double(&entry.file_name()) {
                continue;
            }
            let path = entry.path();
            let target = destination.join(entry.file_name());
            let metadata = path.symlink_metadata()?;
            reject_recovery_link(&metadata)?;
            if metadata.is_dir() {
                stage_recovery_input_with_durability(&path, &target, durability)?;
            } else if metadata.is_file() {
                files.push((path, target, metadata.len()));
            } else {
                return Err(RecoveryError::Validation(format!(
                    "Unsupported recovery input: {}",
                    path.display()
                )));
            }
        }
        if files.len() >= 8 {
            use std::sync::atomic::AtomicUsize;
            let workers = std::thread::available_parallelism()
                .map_or(1, |count| count.get())
                .min(MAX_RECOVERY_HASH_WORKERS)
                .min(files.len());
            if workers > 1 {
                let next = AtomicUsize::new(0);
                let mut results = std::thread::scope(|scope| {
                    let handles = (1..workers)
                        .filter_map(|_| {
                            std::thread::Builder::new()
                                .name("studio-stage-link".into())
                                .spawn_scoped(scope, || {
                                    let mut results = Vec::new();
                                    loop {
                                        let index = next.fetch_add(1, Ordering::Relaxed);
                                        let Some((path, target, len)) = files.get(index) else {
                                            break;
                                        };
                                        results.push((
                                            index,
                                            stage_recovery_file(path, target, *len, durability),
                                        ));
                                    }
                                    results
                                })
                                .ok()
                        })
                        .collect::<Vec<_>>();
                    let mut results = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((path, target, len)) = files.get(index) else {
                            break;
                        };
                        results.push((index, stage_recovery_file(path, target, *len, durability)));
                    }
                    for handle in handles {
                        match handle.join() {
                            Ok(worker) => results.extend(worker),
                            Err(_) => {
                                results.push((
                                    usize::MAX,
                                    Err(RecoveryError::Validation(
                                        "Recovery staging worker panicked".into(),
                                    )),
                                ));
                            }
                        }
                    }
                    results
                });
                results.sort_by_key(|(index, _)| *index);
                for (_, result) in results {
                    result?;
                }
                return Ok(());
            }
        }
        for (path, target, len) in files {
            stage_recovery_file(&path, &target, len, durability)?;
        }
    } else if metadata.is_file() {
        stage_recovery_file(source, destination, metadata.len(), durability)?;
    } else {
        return Err(RecoveryError::Validation(format!(
            "Unsupported recovery input: {}",
            source.display()
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_recovery_file(input: &std::fs::File, destination: &Path) -> bool {
    use std::{os::fd::AsRawFd, os::unix::ffi::OsStrExt};

    let Ok(destination) = std::ffi::CString::new(destination.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::fclonefileat(input.as_raw_fd(), libc::AT_FDCWD, destination.as_ptr(), 0) == 0 }
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct FinalizationMetrics {
    pub content_bytes_hashed: u64,
    pub media_files_sampled: u64,
    pub media_bytes_sampled: u64,
    pub hardlinked_files: u64,
    pub hardlinked_bytes: u64,
    pub copied_files: u64,
    pub copied_bytes: u64,
    pub synced_files: u64,
    pub synced_dirs: u64,
}

static CONTENT_BYTES_HASHED: AtomicU64 = AtomicU64::new(0);
static MEDIA_FILES_SAMPLED: AtomicU64 = AtomicU64::new(0);
static MEDIA_BYTES_SAMPLED: AtomicU64 = AtomicU64::new(0);
static HARDLINKED_FILES: AtomicU64 = AtomicU64::new(0);
static HARDLINKED_BYTES: AtomicU64 = AtomicU64::new(0);
static COPIED_FILES: AtomicU64 = AtomicU64::new(0);
static COPIED_BYTES: AtomicU64 = AtomicU64::new(0);
static SYNCED_FILES: AtomicU64 = AtomicU64::new(0);
static SYNCED_DIRS: AtomicU64 = AtomicU64::new(0);

impl RecoveryManager {
    pub fn reset_finalization_metrics() {
        for counter in [
            &CONTENT_BYTES_HASHED,
            &MEDIA_FILES_SAMPLED,
            &MEDIA_BYTES_SAMPLED,
            &HARDLINKED_FILES,
            &HARDLINKED_BYTES,
            &COPIED_FILES,
            &COPIED_BYTES,
            &SYNCED_FILES,
            &SYNCED_DIRS,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
    }

    pub fn finalization_metrics() -> FinalizationMetrics {
        FinalizationMetrics {
            content_bytes_hashed: CONTENT_BYTES_HASHED.load(Ordering::Relaxed),
            media_files_sampled: MEDIA_FILES_SAMPLED.load(Ordering::Relaxed),
            media_bytes_sampled: MEDIA_BYTES_SAMPLED.load(Ordering::Relaxed),
            hardlinked_files: HARDLINKED_FILES.load(Ordering::Relaxed),
            hardlinked_bytes: HARDLINKED_BYTES.load(Ordering::Relaxed),
            copied_files: COPIED_FILES.load(Ordering::Relaxed),
            copied_bytes: COPIED_BYTES.load(Ordering::Relaxed),
            synced_files: SYNCED_FILES.load(Ordering::Relaxed),
            synced_dirs: SYNCED_DIRS.load(Ordering::Relaxed),
        }
    }
}

struct RecoveryStaging<F> {
    copy: F,
    hardlinked: bool,
}

const DEEP_AUDIT_MEDIA_BYTES: u64 = 16 * 1024 * 1024;

fn deep_audit_replaces_full_validation(
    purpose: RecoveryPurpose,
    status: Option<StudioRecordingStatus>,
    requested: VideoValidation,
    media_bytes: u64,
) -> bool {
    requested == VideoValidation::Full
        && matches!(purpose, RecoveryPurpose::Finalize)
        && !matches!(status, Some(StudioRecordingStatus::InProgress))
        && media_bytes > DEEP_AUDIT_MEDIA_BYTES
}

fn recording_media_bytes(recording: &IncompleteRecording) -> u64 {
    let mut total = 0u64;
    for segment in &recording.recoverable_segments {
        for path in segment
            .display_fragments
            .iter()
            .chain(segment.display_init_segment.iter())
            .chain(segment.camera_fragments.iter().flatten())
            .chain(segment.camera_init_segment.iter())
            .chain(segment.mic_fragments.iter().flatten())
            .chain(segment.system_audio_fragments.iter().flatten())
        {
            if let Ok(metadata) = path.metadata() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn spawn_studio_deep_audit(project: PathBuf, meta: StudioRecordingMeta) {
    let audit_project = project.clone();
    let audit = move || -> Result<(), String> {
        let StudioRecordingMeta::MultipleSegments { inner } = &meta else {
            return Ok(());
        };
        for segment in &inner.segments {
            let video = [Some(&segment.display), segment.camera.as_ref()];
            for track in video.into_iter().flatten() {
                let path = track.path.to_path(&audit_project);
                if path.is_file() {
                    validate_recovery_track(
                        &path,
                        ffmpeg::media::Type::Video,
                        VideoValidation::Full,
                    )
                    .map_err(|error| error.to_string())?;
                }
            }
            for track in [&segment.mic, &segment.system_audio].into_iter().flatten() {
                let path = track.path.to_path(&audit_project);
                if path.is_file() {
                    validate_recovery_track(
                        &path,
                        ffmpeg::media::Type::Audio,
                        VideoValidation::Full,
                    )
                    .map_err(|error| error.to_string())?;
                }
            }
        }
        Ok(())
    };
    let _ = std::thread::Builder::new()
        .name("studio-deep-audit".into())
        .spawn(move || match audit() {
            Ok(()) => debug!(path = %project.display(), "Studio deep media audit passed"),
            Err(error) => {
                warn!(path = %project.display(), %error, "Studio deep media audit failed");
                let sidecar = project.join("recording-finalization-audit.json");
                let payload = serde_json::json!({
                    "status": "failed",
                    "error": error,
                });
                let temporary = project.join(format!(
                    ".recording-audit-{}.json.tmp",
                    uuid::Uuid::new_v4()
                ));
                if let Ok(bytes) = serde_json::to_vec_pretty(&payload)
                    && std::fs::write(&temporary, bytes).is_ok()
                    && std::fs::rename(&temporary, sidecar).is_err()
                {
                    let _ = std::fs::remove_file(&temporary);
                }
            }
        });
}

const RECOVERY_MEDIA_SAMPLE_BYTES: u64 = 4096;
const RECOVERY_SMALL_FILE_BYTES: u64 = 256 * 1024;

#[cfg(unix)]
type RecoveryFileIdentity = (u64, u64);
#[cfg(windows)]
type RecoveryFileIdentity = (u32, u32, u32);
#[cfg(not(any(unix, windows)))]
type RecoveryFileIdentity = ();

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecoveryMediaStamp {
    len: u64,
    modified_ns: u128,
    identity: RecoveryFileIdentity,
    samples: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RecoverySnapshotEntry {
    ContentHash([u8; 32]),
    Media(RecoveryMediaStamp),
}

type RecoverySnapshot = std::collections::BTreeMap<PathBuf, Option<RecoverySnapshotEntry>>;

fn recovery_content_hashed(path: &Path, len: u64) -> bool {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if matches!(extension.as_deref(), Some("json" | "toml" | "txt" | "log"))
        || path
            .components()
            .any(|component| component.as_os_str() == "cursors")
    {
        return true;
    }
    if matches!(
        extension.as_deref(),
        Some("mp4" | "m4s" | "m4a" | "ogg" | "mp3" | "mov" | "webm" | "mkv" | "wav" | "tmp")
    ) {
        return false;
    }
    len <= RECOVERY_SMALL_FILE_BYTES
}

fn recovery_file_identity(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> Result<RecoveryFileIdentity, RecoveryError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = path;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        let file = std::fs::File::open(path)?;
        Ok(SalvageDirectory::identity(&file)?)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, metadata);
        Ok(())
    }
}

fn recovery_media_samples(path: &Path, len: u64) -> Result<[u8; 32], RecoveryError> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let mut digest = blake3::Hasher::new();
    let mut head = vec![0; len.min(RECOVERY_MEDIA_SAMPLE_BYTES) as usize];
    if !head.is_empty() {
        file.read_exact(&mut head)?;
        digest.update(b"head");
        digest.update(&head);
    }
    if len > RECOVERY_MEDIA_SAMPLE_BYTES {
        let tail_len = len.min(RECOVERY_MEDIA_SAMPLE_BYTES);
        file.seek(SeekFrom::Start(len - tail_len))?;
        let mut tail = vec![0; tail_len as usize];
        file.read_exact(&mut tail)?;
        digest.update(b"tail");
        digest.update(&tail);
    }
    MEDIA_FILES_SAMPLED.fetch_add(1, Ordering::Relaxed);
    let sampled = len.min(RECOVERY_MEDIA_SAMPLE_BYTES)
        * if len > RECOVERY_MEDIA_SAMPLE_BYTES {
            2
        } else {
            1
        };
    MEDIA_BYTES_SAMPLED.fetch_add(sampled, Ordering::Relaxed);
    Ok(*digest.finalize().as_bytes())
}

fn recovery_media_stamp(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> Result<RecoveryMediaStamp, RecoveryError> {
    let len = metadata.len();
    let modified_ns = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| RecoveryError::Validation(error.to_string()))?
        .as_nanos();
    let identity = recovery_file_identity(path, metadata)?;
    let samples = recovery_media_samples(path, len)?;
    Ok(RecoveryMediaStamp {
        len,
        modified_ns,
        identity,
        samples,
    })
}

fn hash_recovery_file(root: &Path, path: &Path) -> Result<(PathBuf, Vec<u8>), RecoveryError> {
    use std::io::Read;

    let metadata = path.symlink_metadata()?;
    reject_recovery_link(&metadata)?;
    if !metadata.is_file() {
        return Err(RecoveryError::Validation(format!(
            "Unsupported recovery input: {}",
            path.display()
        )));
    }
    let mut input = std::fs::File::open(path)?;
    let mut digest = blake3::Hasher::new();
    let mut buffer = [0_u8; 65536];
    let mut hashed = 0u64;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hashed = hashed.saturating_add(count as u64);
        digest.update(&buffer[..count]);
    }
    CONTENT_BYTES_HASHED.fetch_add(hashed, Ordering::Relaxed);
    let relative = path
        .strip_prefix(root)
        .map_err(|error| RecoveryError::Validation(error.to_string()))?
        .to_path_buf();
    Ok((relative, digest.finalize().as_bytes().to_vec()))
}

fn recovery_file_entry(
    root: &Path,
    path: &Path,
) -> Result<(PathBuf, RecoverySnapshotEntry), RecoveryError> {
    let metadata = path.symlink_metadata()?;
    reject_recovery_link(&metadata)?;
    if !metadata.is_file() {
        return Err(RecoveryError::Validation(format!(
            "Unsupported recovery input: {}",
            path.display()
        )));
    }
    let relative = path
        .strip_prefix(root)
        .map_err(|error| RecoveryError::Validation(error.to_string()))?
        .to_path_buf();
    if recovery_content_hashed(path, metadata.len()) {
        let (_, digest) = hash_recovery_file(root, path)?;
        let digest: [u8; 32] = digest
            .try_into()
            .map_err(|_| RecoveryError::Validation("Invalid recovery digest".into()))?;
        Ok((relative, RecoverySnapshotEntry::ContentHash(digest)))
    } else {
        Ok((
            relative,
            RecoverySnapshotEntry::Media(recovery_media_stamp(path, &metadata)?),
        ))
    }
}

const MAX_RECOVERY_HASH_WORKERS: usize = 8;

fn fingerprint_recovery_files_parallel(
    root: &Path,
    paths: &[PathBuf],
    workers: usize,
) -> Result<Vec<(PathBuf, RecoverySnapshotEntry)>, RecoveryError> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let drain = || -> Result<Vec<(PathBuf, RecoverySnapshotEntry)>, RecoveryError> {
        let mut entries = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) else {
                break;
            };
            match recovery_file_entry(root, path) {
                Ok(entry) => entries.push(entry),
                Err(error) => {
                    failed.store(true, Ordering::Relaxed);
                    return Err(error);
                }
            }
        }
        Ok(entries)
    };
    std::thread::scope(|scope| {
        let helpers: Vec<_> = (1..workers)
            .filter_map(|_| {
                std::thread::Builder::new()
                    .name("studio-integrity-check".into())
                    .spawn_scoped(scope, drain)
                    .ok()
            })
            .collect();
        let own = drain();
        let results: Vec<_> = std::iter::once(Ok(own))
            .chain(helpers.into_iter().map(|helper| {
                helper.join().map_err(|_| {
                    RecoveryError::Validation("Recovery integrity worker panicked".into())
                })
            }))
            .collect();
        let mut first_error = None;
        let mut combined = Vec::new();
        for entries_result in results {
            match entries_result? {
                Ok(mut entries) => combined.append(&mut entries),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(combined),
        }
    })
}

fn recovery_snapshot(project: &Path) -> Result<RecoverySnapshot, RecoveryError> {
    fn visit(
        root: &Path,
        path: &Path,
        entries: &mut RecoverySnapshot,
        files: &mut Vec<PathBuf>,
        bytes: &mut u64,
    ) -> Result<(), RecoveryError> {
        let metadata = path.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|error| RecoveryError::Validation(error.to_string()))?
            .to_path_buf();
        if metadata.is_dir() {
            let _ = entries.insert(relative, None);
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                if !is_apple_double(&entry.file_name()) {
                    visit(root, &entry.path(), entries, files, bytes)?;
                }
            }
        } else if metadata.is_file() {
            files.push(path.to_path_buf());
            if !recovery_content_hashed(path, metadata.len()) {
                *bytes = bytes.saturating_add(metadata.len());
            }
        } else {
            return Err(RecoveryError::Validation(format!(
                "Unsupported recovery input: {}",
                path.display()
            )));
        }
        Ok(())
    }
    let mut entries = RecoverySnapshot::new();
    let mut files = Vec::new();
    let mut bytes = 0;
    for name in RECOVERY_INPUTS {
        let path = project.join(name);
        match path.symlink_metadata() {
            Ok(_) => visit(project, &path, &mut entries, &mut files, &mut bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(MAX_RECOVERY_HASH_WORKERS)
        .min(files.len().max(1));
    let fingerprints = if bytes >= 32 * 1024 * 1024 && workers > 1 {
        fingerprint_recovery_files_parallel(project, &files, workers)?
    } else {
        files
            .iter()
            .map(|path| recovery_file_entry(project, path))
            .collect::<Result<Vec<_>, _>>()?
    };
    entries.extend(
        fingerprints
            .into_iter()
            .map(|(path, entry)| (path, Some(entry))),
    );
    Ok(entries)
}

impl RecoverySnapshotEntry {
    fn same_content(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::ContentHash(left), Self::ContentHash(right)) => left == right,
            (Self::Media(left), Self::Media(right)) => {
                left.len == right.len && left.samples == right.samples
            }
            _ => false,
        }
    }
}

fn recovery_snapshots_same_content(left: &RecoverySnapshot, right: &RecoverySnapshot) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .all(|(path, entry)| match (entry, right.get(path)) {
                (None, Some(None)) => true,
                (Some(left), Some(Some(right))) => left.same_content(right),
                _ => false,
            })
}

fn recovery_staged_matches_before(
    staged: &Path,
    before: &RecoverySnapshot,
) -> Result<bool, RecoveryError> {
    fn visit(
        root: &Path,
        path: &Path,
        before: &RecoverySnapshot,
        staged: &mut std::collections::BTreeSet<PathBuf>,
        matches: &mut bool,
    ) -> Result<(), RecoveryError> {
        let metadata = path.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|error| RecoveryError::Validation(error.to_string()))?
            .to_path_buf();
        let _ = staged.insert(relative.clone());
        let Some(expected) = before.get(&relative) else {
            *matches = false;
            return Ok(());
        };
        if metadata.is_dir() {
            if expected.is_some() {
                *matches = false;
            }
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                if !is_apple_double(&entry.file_name()) {
                    visit(root, &entry.path(), before, staged, matches)?;
                }
            }
        } else if metadata.is_file() {
            match expected {
                Some(RecoverySnapshotEntry::ContentHash(digest)) => {
                    let (_, current) = hash_recovery_file(root, path)?;
                    if current.as_slice() != digest.as_slice() {
                        *matches = false;
                    }
                }
                Some(RecoverySnapshotEntry::Media(stamp)) => {
                    if metadata.len() != stamp.len {
                        *matches = false;
                    } else {
                        let modified_ns = metadata
                            .modified()?
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_err(|error| RecoveryError::Validation(error.to_string()))?
                            .as_nanos();
                        let unchanged_link = modified_ns == stamp.modified_ns
                            && recovery_file_identity(path, &metadata)? == stamp.identity;
                        if !unchanged_link
                            && recovery_media_samples(path, metadata.len())? != stamp.samples
                        {
                            *matches = false;
                        }
                    }
                }
                None => *matches = false,
            }
        } else {
            return Err(RecoveryError::Validation(format!(
                "Unsupported recovery input: {}",
                path.display()
            )));
        }
        Ok(())
    }
    let mut matches = true;
    let mut seen = std::collections::BTreeSet::new();
    for name in RECOVERY_INPUTS {
        let path = staged.join(name);
        match path.symlink_metadata() {
            Ok(_) => visit(staged, &path, before, &mut seen, &mut matches)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(matches && seen.len() == before.len())
}

fn path_is_hardlinked(path: &Path) -> Result<bool, RecoveryError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(path.symlink_metadata()?.nlink() > 1)
    }
    #[cfg(windows)]
    {
        let file = std::fs::File::open(path)?;
        let mut info = windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION::default();
        use std::os::windows::io::AsRawHandle;
        unsafe {
            windows::Win32::Storage::FileSystem::GetFileInformationByHandle(
                windows::Win32::Foundation::HANDLE(file.as_raw_handle()),
                &mut info,
            )
        }
        .map_err(std::io::Error::other)?;
        Ok(info.nNumberOfLinks > 1)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(false)
    }
}

fn sync_recovery_input(path: &Path) -> Result<(), RecoveryError> {
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            sync_recovery_input(&entry?.path())?;
        }
        #[cfg(unix)]
        {
            std::fs::File::open(path)?.sync_all()?;
            SYNCED_DIRS.fetch_add(1, Ordering::Relaxed);
        }
    } else if !path_is_hardlinked(path)? {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?
            .sync_all()?;
        SYNCED_FILES.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

const RECOVERY_PUBLICATION: &str = ".recovery-publication.json";
const RECOVERY_PUBLICATION_RECEIPT: &str = "publication-receipt.json";
const RECOVERY_PUBLICATION_MAX_BYTES: u64 = 8192;

#[derive(Clone, Copy)]
enum RecoveryPublicationStampVersion {
    V1,
    V2,
    /// Leaves `._` AppleDouble entries out of the segments stamp. Receipts
    /// written as V1/V2 keep hashing them, so publications those builds
    /// interrupted still reconcile.
    V3,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryPublication {
    version: u32,
    project: PathBuf,
    workspace: String,
    original: RecoveryPublicationState,
    staged: RecoveryPublicationState,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RecoveryPublicationState {
    segments: Option<[u8; 32]>,
    meta: Option<[u8; 32]>,
    config: Option<[u8; 32]>,
}

fn open_recovery_publication_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || reject_recovery_link(&metadata).is_err() {
        return Err(std::io::Error::other("Invalid recovery publication file"));
    }
    Ok(file)
}

fn omission_digest(file: &mut std::fs::File) -> std::io::Result<blake3::Hash> {
    let mut digest = blake3::Hasher::new();
    digest.update_reader(file)?;
    Ok(digest.finalize())
}

// A failed publication or later full rebuild must not label a different movie.
// Keep these receipts outside the content snapshot and never replace one.
fn record_omitted_tail(project: &Path, staged: &Path, medium: &str) -> std::io::Result<()> {
    let mut file = open_recovery_publication_file(staged)?;
    let digest = omission_digest(&mut file)?;
    let prefix = format!(".instant-{medium}-omitted");
    for name in [
        format!("{prefix}-{digest}"),
        format!("{prefix}-{}", file.metadata()?.len()),
        prefix,
    ] {
        let path = project.join(name);
        match std::fs::File::create_new(&path) {
            Ok(marker) => marker.sync_all()?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                open_recovery_publication_file(&path)?;
            }
            Err(error) => return Err(error),
        }
    }
    #[cfg(unix)]
    std::fs::File::open(project)?.sync_all()?;
    Ok(())
}

#[derive(PartialEq, Eq)]
struct OmissionVersion {
    #[cfg(unix)]
    id: (u64, u64),
    #[cfg(windows)]
    id: (u32, u32, u32),
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(windows)]
    changed: i64,
}

fn omission_version(file: &std::fs::File) -> std::io::Result<OmissionVersion> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(windows)]
    let changed = {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx},
        };
        let mut info = FILE_BASIC_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileBasicInfo,
                std::ptr::from_mut(&mut info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        }
        .map_err(std::io::Error::other)?;
        info.ChangeTime
    };
    let metadata = file.metadata()?;
    Ok(OmissionVersion {
        id: SalvageDirectory::identity(file)?,
        size: metadata.len(),
        modified: metadata.modified()?,
        #[cfg(unix)]
        changed: (metadata.ctime(), metadata.ctime_nsec()),
        #[cfg(windows)]
        changed,
    })
}

fn omission_marker(path: &Path) -> std::io::Result<bool> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
        Ok(info) if info.is_file() && reject_recovery_link(&info).is_ok() => Ok(true),
        Ok(_) => Err(std::io::Error::other("Invalid Instant recovery marker")),
    }
}

pub(crate) fn recovered_output_omits(project: &Path, medium: &str) -> std::io::Result<bool> {
    use std::{collections::VecDeque, sync::Mutex};
    static POSITIVE: Mutex<VecDeque<(OmissionVersion, blake3::Hash)>> = Mutex::new(VecDeque::new());
    let prefix = format!(".instant-{medium}-omitted");
    if !omission_marker(&project.join(&prefix))? {
        return Ok(false);
    }
    let root = SalvageDirectory::open(project)?;
    let output = project.join("content/output.mp4");
    let content = SalvageDirectory::pin(&output)?;
    let mut file = match open_recovery_publication_file(&output) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let before = omission_version(&file)?;
    if !omission_marker(&project.join(format!("{prefix}-{}", before.size)))? {
        return Ok(false);
    }
    // A cache hit may retain a warning, but never authorize sharing.
    let cache = || POSITIVE.lock().unwrap_or_else(|error| error.into_inner());
    let matches = |digest| omission_marker(&project.join(format!("{prefix}-{digest}")));
    let cached = cache()
        .iter()
        .find(|(version, _)| version == &before)
        .map(|(_, digest)| *digest);
    if let Some(digest) = cached
        && matches(digest)?
    {
        return Ok(true);
    }
    let digest = omission_digest(&mut file)?;
    root.require_directory(project)?;
    content.require_directory(&project.join("content"))?;
    if before != omission_version(&file)?
        || before != omission_version(&open_recovery_publication_file(&output)?)?
    {
        return Err(std::io::Error::other(
            "Instant output changed during verification",
        ));
    }
    if !matches(digest)? {
        return Ok(false);
    }
    let mut recent = cache();
    recent.truncate(15);
    recent.push_front((before, digest));
    Ok(true)
}

fn recovery_publication_file_digest(path: &Path) -> Result<Option<[u8; 32]>, RecoveryError> {
    use sha2::Digest;
    use std::io::Read;
    let mut file = match open_recovery_publication_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut digest = sha2::Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(Some(digest.finalize().into()))
}

fn recovery_publication_segments_stamp(
    path: &Path,
    version: RecoveryPublicationStampVersion,
) -> Result<Option<[u8; 32]>, RecoveryError> {
    // These stamps locate the interrupted rename; ordinary recovery still validates media content.
    use sha2::Digest;
    #[derive(serde::Serialize)]
    struct Entry {
        directory: bool,
        size: u64,
        modified: Duration,
        created: Option<Duration>,
        #[cfg(unix)]
        identity: (u64, u64),
    }
    fn visit(
        root: &Path,
        path: &Path,
        entries: &mut std::collections::BTreeMap<PathBuf, Entry>,
        version: RecoveryPublicationStampVersion,
    ) -> Result<(), RecoveryError> {
        let metadata = path.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(RecoveryError::Validation(
                "Invalid publication tree entry".into(),
            ));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let _ = entries.insert(
            path.strip_prefix(root)
                .map_err(|error| RecoveryError::Validation(error.to_string()))?
                .to_path_buf(),
            Entry {
                directory: metadata.is_dir(),
                // V1 persists allocation sizes; some filesystems change directory sizes on rename.
                size: if metadata.is_dir()
                    && matches!(
                        version,
                        RecoveryPublicationStampVersion::V2 | RecoveryPublicationStampVersion::V3
                    ) {
                    0
                } else {
                    metadata.len()
                },
                modified: metadata
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|error| RecoveryError::Validation(error.to_string()))?,
                created: metadata
                    .created()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()),
                #[cfg(unix)]
                identity: (metadata.dev(), metadata.ino()),
            },
        );
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                if matches!(version, RecoveryPublicationStampVersion::V3)
                    && is_apple_double(&entry.file_name())
                {
                    continue;
                }
                visit(root, &entry.path(), entries, version)?;
            }
        }
        Ok(())
    }
    match path.symlink_metadata() {
        Ok(metadata) => {
            reject_recovery_link(&metadata)?;
            if !metadata.is_dir() {
                return Err(RecoveryError::Validation(
                    "Publication segments are not a directory".into(),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let mut entries = std::collections::BTreeMap::new();
    visit(path, path, &mut entries, version)?;
    Ok(Some(
        sha2::Sha256::digest(serde_json::to_vec(&entries)?).into(),
    ))
}

fn recovery_publication_state(project: &Path) -> Result<RecoveryPublicationState, RecoveryError> {
    recovery_publication_state_for_version(project, RecoveryPublicationStampVersion::V3)
}

fn recovery_publication_state_for_version(
    project: &Path,
    version: RecoveryPublicationStampVersion,
) -> Result<RecoveryPublicationState, RecoveryError> {
    for path in [project.to_path_buf(), project.join("content")] {
        let metadata = path.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        if !metadata.is_dir() {
            return Err(RecoveryError::Validation(
                "Invalid publication directory".into(),
            ));
        }
    }
    Ok(RecoveryPublicationState {
        segments: recovery_publication_segments_stamp(&project.join("content/segments"), version)?,
        meta: recovery_publication_file_digest(&project.join("recording-meta.json"))?,
        config: recovery_publication_file_digest(&project.join("project-config.json"))?,
    })
}

fn recovery_publication_workspace(project: &Path, name: &str) -> Result<PathBuf, RecoveryError> {
    let id = name
        .strip_prefix(".recovery-")
        .and_then(|value| uuid::Uuid::parse_str(value).ok())
        .filter(|id| name == format!(".recovery-{id}"))
        .ok_or_else(|| {
            RecoveryError::Validation("Invalid publication workspace generation".into())
        })?;
    let workspace = project.join(format!(".recovery-{id}"));
    let metadata = workspace.symlink_metadata()?;
    reject_recovery_link(&metadata)?;
    if !metadata.is_dir() {
        return Err(RecoveryError::Validation(
            "Invalid publication workspace".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(RecoveryError::Validation(
                "Publication workspace is not privately owned".into(),
            ));
        }
    }
    Ok(workspace)
}

fn read_recovery_publication(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = open_recovery_publication_file(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        if metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(std::io::Error::other(
                "Recovery publication receipt is not privately owned",
            ));
        }
    }
    let mut bytes = Vec::new();
    file.take(RECOVERY_PUBLICATION_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > RECOVERY_PUBLICATION_MAX_BYTES {
        return Err(std::io::Error::other(
            "Recovery publication receipt is too large",
        ));
    }
    Ok(bytes)
}

fn finish_recovery_publication(
    project: &Path,
    workspace: &Path,
    bytes: &[u8],
) -> Result<(), RecoveryError> {
    if read_recovery_publication(&project.join(RECOVERY_PUBLICATION))? != bytes
        || read_recovery_publication(&workspace.join(RECOVERY_PUBLICATION_RECEIPT))? != bytes
    {
        return Err(RecoveryError::Validation(
            "Publication receipt changed; evidence retained".into(),
        ));
    }
    std::fs::remove_file(project.join(RECOVERY_PUBLICATION))?;
    Ok(())
}

fn begin_recovery_publication(project: &Path, workspace: &Path) -> Result<Vec<u8>, RecoveryError> {
    use std::io::Write;
    let name = workspace
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            RecoveryError::Validation("Missing publication workspace generation".into())
        })?;
    if workspace != recovery_publication_workspace(project, name)?.as_path() {
        return Err(RecoveryError::Validation(
            "Publication workspace is outside the project".into(),
        ));
    }
    let receipt = RecoveryPublication {
        version: 3,
        project: project.canonicalize()?,
        workspace: name.into(),
        original: recovery_publication_state(project)?,
        staged: recovery_publication_state(&workspace.join("staged"))?,
    };
    if receipt.original.segments.is_none()
        || receipt.original.meta.is_none()
        || receipt.staged.segments.is_none()
        || receipt.staged.meta.is_none()
        || receipt.staged.config.is_none()
    {
        return Err(RecoveryError::Validation(
            "Incomplete recovery publication".into(),
        ));
    }
    let bytes = serde_json::to_vec(&receipt)?;
    if bytes.len() as u64 > RECOVERY_PUBLICATION_MAX_BYTES {
        return Err(RecoveryError::Validation(
            "Recovery publication receipt is too large".into(),
        ));
    }
    for path in [
        workspace.join(RECOVERY_PUBLICATION_RECEIPT),
        project.join(RECOVERY_PUBLICATION),
    ] {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let mut file = options.open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    Ok(bytes)
}

fn reconcile_recovery_publication(project: &Path) -> Result<(), RecoveryError> {
    let bytes = match read_recovery_publication(&project.join(RECOVERY_PUBLICATION)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            restore_unpublished_originals(project)?;
            if !project.join("content/segments").try_exists()?
                && RecordingMeta::load_for_project(project)
                    .ok()
                    .is_some_and(|meta| meta.studio_meta().is_some())
            {
                for entry in std::fs::read_dir(project)? {
                    if entry?
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".recovery-")
                    {
                        return Err(RecoveryError::Validation("Missing segments with an unbound recovery workspace; evidence retained".into()));
                    }
                }
            }
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let receipt: RecoveryPublication = serde_json::from_slice(&bytes)?;
    let version = match receipt.version {
        1 => RecoveryPublicationStampVersion::V1,
        2 => RecoveryPublicationStampVersion::V2,
        3 => RecoveryPublicationStampVersion::V3,
        _ => {
            return Err(RecoveryError::Validation(
                "Invalid publication identity; evidence retained".into(),
            ));
        }
    };
    if receipt.project != project.canonicalize()?
        || receipt.original.meta.is_none()
        || receipt.original.segments.is_none()
        || receipt.staged.meta.is_none()
        || receipt.staged.segments.is_none()
        || receipt.staged.config.is_none()
    {
        return Err(RecoveryError::Validation(
            "Invalid publication identity; evidence retained".into(),
        ));
    }
    let workspace = recovery_publication_workspace(project, &receipt.workspace)?;
    if read_recovery_publication(&workspace.join(RECOVERY_PUBLICATION_RECEIPT))? != bytes {
        return Err(RecoveryError::Validation(
            "Publication generation does not match its workspace".into(),
        ));
    }
    let current = recovery_publication_state_for_version(project, version)?;
    let staged = recovery_publication_state_for_version(&workspace.join("staged"), version)?;
    let backup =
        recovery_publication_segments_stamp(&workspace.join("original-segments"), version)?;
    let backup_config =
        recovery_publication_file_digest(&workspace.join("original-project-config.json"))?;
    if recovery_publication_file_digest(&workspace.join("original-recording-meta.json"))?
        != receipt.original.meta
    {
        return Err(RecoveryError::Validation(
            "Original publication metadata changed".into(),
        ));
    }
    let config_rolled_back = current.meta == receipt.original.meta
        && current.config == receipt.original.config
        && staged.meta == receipt.staged.meta
        && staged.config.is_none()
        && backup_config.is_none();
    let before_move = (current == receipt.original
        && staged == receipt.staged
        && backup.is_none()
        && (backup_config == receipt.original.config || backup_config.is_none()))
        || (config_rolled_back
            && current == receipt.original
            && staged.segments == receipt.staged.segments
            && backup.is_none());
    let missing_segments = (current.segments.is_none()
        && current.meta == receipt.original.meta
        && current.config == receipt.original.config
        && staged == receipt.staged
        && backup == receipt.original.segments
        && backup_config == receipt.original.config)
        || (config_rolled_back
            && current.segments.is_none()
            && staged.segments == receipt.staged.segments
            && backup == receipt.original.segments);
    let installed_segments = (current.segments == receipt.staged.segments
        && current.meta == receipt.original.meta
        && backup == receipt.original.segments
        && backup_config == receipt.original.config
        && staged.segments.is_none()
        && staged.meta == receipt.staged.meta
        && ((current.config == receipt.original.config && staged.config == receipt.staged.config)
            || (current.config == receipt.staged.config && staged.config.is_none())))
        || (config_rolled_back
            && current.segments == receipt.staged.segments
            && staged.segments.is_none()
            && backup == receipt.original.segments);
    let committed = current == receipt.staged
        && backup == receipt.original.segments
        && backup_config == receipt.original.config
        && staged.segments.is_none()
        && staged.meta.is_none()
        && staged.config.is_none();
    if missing_segments {
        let destination = project.join("content/segments");
        match destination.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(RecoveryError::Validation(
                    "Canonical segments appeared during reconciliation".into(),
                ));
            }
            Err(error) => return Err(error.into()),
        }
        rename_recovery_path(&workspace.join("original-segments"), &destination)?;
        if recovery_publication_state_for_version(project, version)? != receipt.original {
            return Err(RecoveryError::Validation(
                "Restored publication state changed; evidence retained".into(),
            ));
        }
    } else if installed_segments && !committed {
        // The metadata replace is the commit point, so recovered segments
        // installed under the original metadata are an uncommitted
        // publication: the editor would look for the original fragment
        // directories and find the rebuilt files instead. Roll it back to the
        // original layout. Each step leaves a state this reconciliation
        // accepts, so a crash part way through resumes here.
        // The staged config is gone once publication installed it. Its bytes
        // can equal the original's, so whether it was installed is read from
        // the files, not from the digests.
        let config = project.join("project-config.json");
        if !workspace.join("staged/project-config.json").try_exists()? {
            let backup_config = workspace.join("original-project-config.json");
            if receipt.original.config.is_some() {
                if backup_config.try_exists()? {
                    rename_recovery_path(&backup_config, &config)?;
                }
            } else if config.try_exists()? {
                std::fs::remove_file(&config)?;
            }
        }
        let staged_segments = workspace.join("staged/content/segments");
        match staged_segments.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(RecoveryError::Validation(
                    "Conflicting recovery publication state; all files retained".into(),
                ));
            }
            Err(error) => return Err(error.into()),
        }
        rename_recovery_path(&project.join("content/segments"), &staged_segments)?;
        return reconcile_recovery_publication(project);
    } else if !before_move && !committed {
        return Err(RecoveryError::Validation(
            "Conflicting recovery publication state; all files retained".into(),
        ));
    }
    finish_recovery_publication(project, &workspace, &bytes)
}

/// Older builds accepted a publication that installed the recovered segments
/// but never replaced the metadata, then finished its journal. The project's
/// metadata still describes the original fragments, which sit in a
/// `.recovery-*/original-segments` backup, so the editor cannot open it. When
/// exactly one backup belongs to the current metadata (byte for byte, or
/// differing only in a status a later scan marked) and the project lacks any of
/// its files, the original layout is put back. Nothing is deleted: whatever
/// the project held moves into that workspace as `displaced-segments`. Every
/// step leaves a state this function still recognises, so a crash part way
/// through resumes on the next lock.
fn restore_unpublished_originals(project: &Path) -> Result<bool, RecoveryError> {
    let Ok(current_meta) = std::fs::read(project.join("recording-meta.json")) else {
        return Ok(false);
    };
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(project)? {
        let entry = entry?;
        if !is_recovery_workspace(&entry.file_name()) {
            continue;
        }
        let workspace = entry.path();
        let backup = workspace.join("original-segments");
        let is_plain_dir = |path: &Path| {
            path.symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir() && reject_recovery_link(&metadata).is_ok())
        };
        if !is_plain_dir(&workspace) || !is_plain_dir(&backup) {
            continue;
        }
        let Ok(original_meta) = std::fs::read(workspace.join("original-recording-meta.json"))
        else {
            continue;
        };
        let Some(media) = unpublished_backup_media(&current_meta, &original_meta, &backup) else {
            continue;
        };
        candidates.push((media, workspace, original_meta));
    }
    candidates.sort_by_key(|(media, _, _)| std::cmp::Reverse(*media));
    let (workspace, original_meta) = match candidates.as_slice() {
        [] => return Ok(false),
        [(_, workspace, meta)] => (workspace.clone(), meta.clone()),
        [(best, workspace, meta), (next, _, _), ..] if best > next => {
            (workspace.clone(), meta.clone())
        }
        _ => {
            return Err(RecoveryError::Validation(
                "Several recovery backups match this recording; all files retained".into(),
            ));
        }
    };
    // Every rename below goes through these directories, so a link or
    // junction could carry the restore outside the recording.
    for path in [project.join("content"), project.join("content/segments")] {
        match path.symlink_metadata() {
            Ok(metadata) => {
                reject_recovery_link(&metadata)?;
                if !metadata.is_dir() {
                    return Err(RecoveryError::Validation(
                        "Recording content is not a directory; all files retained".into(),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let backup = workspace.join("original-segments");
    let segments = project.join("content/segments");
    if backup_files_present(&backup, &segments)? {
        return Ok(false);
    }
    warn!(project = %project.display(), workspace = %workspace.display(), "Restoring original media an interrupted recovery left in its backup");
    if current_meta != original_meta {
        let temporary = project.join(format!(".recording-meta-{}.json", uuid::Uuid::new_v4()));
        {
            use std::io::Write;
            // Windows only flushes a file through a handle that can write it.
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&original_meta)?;
            file.sync_all()?;
        }
        if let Err(error) = rename_recovery_path(&temporary, &project.join("recording-meta.json")) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
    }
    let backup_config = workspace.join("original-project-config.json");
    if !workspace.join("staged/project-config.json").try_exists()? && backup_config.is_file() {
        rename_recovery_path(&backup_config, &project.join("project-config.json"))?;
    }
    if segments.symlink_metadata().is_ok() {
        let displaced = (0..)
            .map(|index| match index {
                0 => workspace.join("displaced-segments"),
                index => workspace.join(format!("displaced-segments-{index}")),
            })
            .find(|path| path.symlink_metadata().is_err())
            .ok_or_else(|| RecoveryError::Validation("No free displaced segments name".into()))?;
        rename_recovery_path(&segments, &displaced)?;
    }
    std::fs::create_dir_all(project.join("content"))?;
    rename_recovery_path(&backup, &segments)?;
    Ok(true)
}

/// How many media files `backup` holds for the display tracks the original
/// metadata names, when that metadata is the one the project still carries.
fn unpublished_backup_media(current: &[u8], original: &[u8], backup: &Path) -> Option<usize> {
    let mut current: serde_json::Value = serde_json::from_slice(current).ok()?;
    let mut original: serde_json::Value = serde_json::from_slice(original).ok()?;
    let display_paths = original
        .get("segments")
        .and_then(serde_json::Value::as_array)
        .map(|segments| {
            segments
                .iter()
                .map(|segment| segment.pointer("/display/path"))
                .collect::<Vec<_>>()
        })
        .or_else(|| Some(vec![original.pointer("/display/path")]))?
        .into_iter()
        .map(|path| path.and_then(serde_json::Value::as_str).map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    if current != original {
        // A scan that found no media marks the project failed; that status is
        // the only change it makes.
        let failed = current
            .pointer("/status/status")
            .is_some_and(|status| status == "Failed");
        let (Some(current), Some(original)) = (current.as_object_mut(), original.as_object_mut())
        else {
            return None;
        };
        current.remove("status");
        original.remove("status");
        if !failed || current != original {
            return None;
        }
    }
    let mut media = 0;
    for path in display_paths {
        let relative = Path::new(&path.replace('\\', "/"))
            .strip_prefix("content/segments")
            .ok()?
            .to_path_buf();
        if relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return None;
        }
        let track = backup.join(relative);
        let metadata = track.symlink_metadata().ok()?;
        let count = if metadata.is_file() {
            usize::from(metadata.len() > 0)
        } else if metadata.is_dir() {
            std::fs::read_dir(&track)
                .ok()?
                .flatten()
                .filter(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    name.ends_with(".m4s")
                        || name.ends_with(".m4s.tmp")
                        || name.starts_with("respawn-")
                })
                .count()
        } else {
            0
        };
        if count == 0 {
            return None;
        }
        media += count;
    }
    Some(media)
}

/// Whether every file in `backup` is also in `segments` at the same relative
/// path and size, so restoring the backup would add nothing.
fn backup_files_present(backup: &Path, segments: &Path) -> Result<bool, RecoveryError> {
    if segments.symlink_metadata().is_err() {
        return Ok(false);
    }
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        for entry in std::fs::read_dir(backup.join(&relative))? {
            let entry = entry?;
            let relative = relative.join(entry.file_name());
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                pending.push(relative);
            } else if !segments
                .join(&relative)
                .symlink_metadata()
                .is_ok_and(|present| present.is_file() && present.len() == metadata.len())
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn publish_recovery(project: &Path, workspace: &Path) -> Result<(), RecoveryError> {
    publish_recovery_with(project, workspace, rename_recovery_path)
}

fn publish_recovery_with_source(
    project: &Path,
    workspace: &Path,
    source: &RelocatableSource,
) -> Result<(), RecoveryError> {
    let original = project.join("content/segments");
    let backup = workspace.join("original-segments");
    publish_recovery_with(project, workspace, |from, to| {
        rename_recovery_path_with_source(from, to, &original, &backup, source)
    })
}

fn rename_recovery_path_with_source(
    from: &Path,
    to: &Path,
    original: &Path,
    backup: &Path,
    source: &RelocatableSource,
) -> std::io::Result<()> {
    if (from == original && to == backup) || (from == backup && to == original) {
        source.relocate_from(from, to.to_path_buf())
    } else {
        rename_recovery_path(from, to)
    }
}

/// Antivirus, the search indexer and cloud sync briefly hold files that
/// recovery just wrote, and Windows refuses to rename a file, or a directory
/// holding one, while another handle is open. Publication and its rollback
/// retry those refusals for a few seconds so a scan does not strand a project
/// between its original and recovered layouts.
fn rename_recovery_path(source: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const ERROR_LOCK_VIOLATION: i32 = 33;
        let started = std::time::Instant::now();
        loop {
            match std::fs::rename(source, destination) {
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
                    ) && started.elapsed() < Duration::from_secs(5) =>
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    std::fs::rename(source, destination)
}

fn publish_recovery_with(
    project: &Path,
    workspace: &Path,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), RecoveryError> {
    let staged = workspace.join("staged");
    let original_segments = project.join("content/segments");
    let backup_segments = workspace.join("original-segments");
    let config = project.join("project-config.json");
    let backup_config = workspace.join("original-project-config.json");
    let had_config = config.try_exists()?;
    if had_config {
        copy_recovery_input(&config, &backup_config)?;
    }
    copy_recovery_input(
        &project.join("recording-meta.json"),
        &workspace.join("original-recording-meta.json"),
    )?;
    let publication = begin_recovery_publication(project, workspace)?;
    if let Err(error) = rename(&original_segments, &backup_segments) {
        finish_recovery_publication(project, workspace, &publication)?;
        return Err(error.into());
    }
    let mut segments_published = false;
    let mut config_published = false;
    let result = (|| {
        rename(&staged.join("content/segments"), &original_segments)?;
        segments_published = true;
        rename(&staged.join("project-config.json"), &config)?;
        config_published = true;
        rename(
            &staged.join("recording-meta.json"),
            &project.join("recording-meta.json"),
        )?;
        Ok::<_, std::io::Error>(())
    })();
    if let Err(error) = result {
        let rollback = (|| {
            if config_published {
                if had_config {
                    rename(&backup_config, &config)?;
                } else {
                    std::fs::remove_file(&config)?;
                }
            }
            if segments_published {
                rename(&original_segments, &staged.join("content/segments"))?;
            }
            rename(&backup_segments, &original_segments)?;
            Ok::<_, std::io::Error>(())
        })();
        if let Err(rollback_error) = rollback {
            return Err(RecoveryError::Validation(format!(
                "Publication failed: {error}; rollback failed: {rollback_error}; original media and metadata retained at {}",
                workspace.display()
            )));
        }
        finish_recovery_publication(project, workspace, &publication)?;
        return Err(error.into());
    }
    finish_recovery_publication(project, workspace, &publication)?;
    Ok(())
}

fn finalized_audio_name(segment_dir: &Path, stem: &str, fragments: &[PathBuf]) -> String {
    let m4a = format!("{stem}.m4a");
    if let [source] = fragments
        && source
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("m4a"))
    {
        let output = segment_dir.join(&m4a);
        let source = if source.is_file() {
            source.as_path()
        } else {
            output.as_path()
        };
        if ffmpeg::format::input(source).is_ok_and(|input| {
            input.streams().best(ffmpeg::media::Type::Video).is_none()
                && input
                    .streams()
                    .best(ffmpeg::media::Type::Audio)
                    .is_some_and(|stream| stream.parameters().id() == ffmpeg::codec::Id::AAC)
        }) {
            return m4a;
        }
    }
    format!("{stem}.ogg")
}

fn finalize_m4a(source: &Path, output: &Path) -> Result<(), RecoveryError> {
    let temporary = output.with_extension(format!("{}.m4a", uuid::Uuid::new_v4()));
    remux_file(source, &temporary).map_err(RecoveryError::AudioConcat)?;
    replace_file(&temporary, output)?;
    if source != output {
        std::fs::remove_file(source)?;
    }
    Ok(())
}

fn validate_recovered_track(path: &Path, kind: ffmpeg::media::Type) -> Result<(), RecoveryError> {
    validate_recovery_track(path, kind, VideoValidation::Full)
}

const MAX_AUDIO_VALIDATION_WORKERS: usize = 4;

const AUDIO_FINALIZE_STACK_SIZE: usize = 16 * 1024 * 1024;

fn validate_recovered_audio_in_order(paths: &[&PathBuf]) -> Result<(), RecoveryError> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(MAX_AUDIO_VALIDATION_WORKERS)
        .min(paths.len());
    if workers <= 1 {
        for path in paths {
            validate_recovered_track(path, ffmpeg::media::Type::Audio)?;
        }
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    let drain = || {
        let mut results = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = paths.get(index) else {
                break;
            };
            results.push((
                index,
                validate_recovered_track(path, ffmpeg::media::Type::Audio),
            ));
        }
        results
    };
    let mut results = std::thread::scope(|scope| {
        let helpers = (1..workers)
            .filter_map(|_| {
                std::thread::Builder::new()
                    .name("studio-audio-validate".into())
                    .stack_size(AUDIO_FINALIZE_STACK_SIZE)
                    .spawn_scoped(scope, drain)
                    .ok()
            })
            .collect::<Vec<_>>();
        let mut results = drain();
        for helper in helpers {
            match helper.join() {
                Ok(helper_results) => results.extend(helper_results),
                Err(_) => {
                    return Err(RecoveryError::Validation(
                        "Studio audio validation panicked".into(),
                    ));
                }
            }
        }
        Ok(results)
    })?;
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().try_for_each(|(_, result)| result)
}

fn validate_recovered_audio_inputs_bounded(paths: &[&PathBuf]) -> Result<(), RecoveryError> {
    if paths.len() <= 2 {
        for path in paths {
            validate_recovery_track(path, ffmpeg::media::Type::Audio, VideoValidation::Bounded)?;
        }
        return Ok(());
    }
    let middle = paths.len() / 2;
    let mut sampled = vec![0, middle, paths.len() - 1];
    sampled.sort_unstable();
    sampled.dedup();
    for index in sampled {
        validate_recovery_track(
            paths[index],
            ffmpeg::media::Type::Audio,
            VideoValidation::Bounded,
        )?;
    }
    Ok(())
}

fn full_validation_decode_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get().min(8))
}

fn validate_recovery_track(
    path: &Path,
    kind: ffmpeg::media::Type,
    video_validation: VideoValidation,
) -> Result<(), RecoveryError> {
    if video_validation == VideoValidation::Bounded {
        return validate_recovery_track_bounded(path, kind);
    }
    let validate = || -> Result<(), String> {
        let mut input = cap_enc_ffmpeg::remux::open_input_without_rate_analysis(path)
            .map_err(|error| error.to_string())?;
        let stream = input
            .streams()
            .best(kind)
            .ok_or_else(|| format!("Missing {kind:?} stream"))?;
        let index = stream.index();
        let mut context = ffmpeg::codec::Context::from_parameters(stream.parameters())
            .map_err(|error| error.to_string())?;
        if kind == ffmpeg::media::Type::Video && video_validation == VideoValidation::Full {
            context.set_threading(ffmpeg::threading::Config {
                kind: ffmpeg::threading::Type::Frame,
                count: full_validation_decode_threads(),
            });
        }
        let codec =
            ffmpeg::decoder::find(context.id()).ok_or_else(|| "Decoder unavailable".to_string())?;
        let mut decoder = context.decoder();
        decoder.check(ffmpeg::codec::decoder::Check::EXPLODE | ffmpeg::codec::decoder::Check::CRC);
        let mut decoder = decoder.open_as(codec).map_err(|error| error.to_string())?;
        let mut frame = unsafe { ffmpeg::Frame::empty() };
        let mut decoded = false;
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match packet.read(&mut input) {
                Ok(()) => {}
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => return Err(error.to_string()),
            }
            if packet.stream() != index {
                continue;
            }
            if packet.is_corrupt() {
                return Err("Corrupt packet".into());
            }
            if decoded
                && kind == ffmpeg::media::Type::Video
                && video_validation == VideoValidation::Bounded
            {
                continue;
            }
            decoder
                .send_packet(&packet)
                .map_err(|error| error.to_string())?;
            loop {
                match decoder.receive_frame(&mut frame) {
                    Ok(()) if !frame.is_corrupt() => decoded = true,
                    Ok(()) => return Err("Corrupt decoded frame".into()),
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        decoder.send_eof().map_err(|error| error.to_string())?;
        loop {
            match decoder.receive_frame(&mut frame) {
                Ok(()) if !frame.is_corrupt() => decoded = true,
                Ok(()) => return Err("Corrupt decoded frame".into()),
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => return Err(error.to_string()),
            }
        }
        if !decoded {
            return Err("Track contains no decoded frames".into());
        }
        Ok(())
    };
    validate().map_err(|error| RecoveryError::Validation(format!("{}: {error}", path.display())))
}

fn validate_recovery_track_bounded(
    path: &Path,
    kind: ffmpeg::media::Type,
) -> Result<(), RecoveryError> {
    let validate = || -> Result<(), String> {
        let mut input = cap_enc_ffmpeg::remux::open_input_without_rate_analysis(path)
            .map_err(|error| error.to_string())?;
        let (index, context) = {
            let stream = input
                .streams()
                .best(kind)
                .ok_or_else(|| format!("Missing {kind:?} stream"))?;
            let context = ffmpeg::codec::Context::from_parameters(stream.parameters())
                .map_err(|error| error.to_string())?;
            (stream.index(), context)
        };
        let duration_us = input.duration();
        let codec =
            ffmpeg::decoder::find(context.id()).ok_or_else(|| "Decoder unavailable".to_string())?;
        let mut decoder = context.decoder();
        decoder.check(ffmpeg::codec::decoder::Check::EXPLODE | ffmpeg::codec::decoder::Check::CRC);
        let mut decoder = decoder.open_as(codec).map_err(|error| error.to_string())?;
        let mut frame = unsafe { ffmpeg::Frame::empty() };
        let packet_limit = match kind {
            ffmpeg::media::Type::Video => 256,
            _ => 512,
        };
        let mut decode_until_frame = |decoder: &mut ffmpeg::decoder::Opened,
                                      input: &mut ffmpeg::format::context::Input|
         -> Result<(), String> {
            let mut attempts = 0;
            loop {
                let mut packet = ffmpeg::Packet::empty();
                match packet.read(input) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Eof) => {
                        return Err("No decodable frames found".into());
                    }
                    Err(error) => return Err(error.to_string()),
                }
                if packet.stream() != index {
                    continue;
                }
                if packet.is_corrupt() {
                    return Err("Corrupt packet".into());
                }
                attempts += 1;
                match decoder.send_packet(&packet) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {}
                    Err(error) => return Err(error.to_string()),
                }
                match decoder.receive_frame(&mut frame) {
                    Ok(()) if !frame.is_corrupt() => return Ok(()),
                    Ok(()) => return Err("Corrupt decoded frame".into()),
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {}
                    Err(ffmpeg::Error::Eof) => {
                        return Err("Track ended without a decoded frame".into());
                    }
                    Err(error) => return Err(error.to_string()),
                }
                if attempts >= packet_limit {
                    return Err(format!(
                        "No decodable frames found within {packet_limit} packets"
                    ));
                }
            }
        };
        decode_until_frame(&mut decoder, &mut input)?;
        if duration_us > 4_000_000 {
            let target_us = duration_us.saturating_sub(2_000_000);
            let target = ffmpeg::rescale::Rescale::rescale(
                &target_us,
                (1, 1_000_000),
                ffmpeg::rescale::TIME_BASE,
            );
            decoder.flush();
            input
                .seek(target, ..target)
                .map_err(|error| format!("Failed to seek near track end: {error}"))?;
            decode_until_frame(&mut decoder, &mut input)?;
        }
        Ok(())
    };
    validate().map_err(|error| RecoveryError::Validation(format!("{}: {error}", path.display())))
}

fn start_time_or_display_fallback(
    original_time: Option<f64>,
    display_start_time: Option<f64>,
) -> Option<f64> {
    original_time.or(display_start_time)
}

#[cfg(test)]
fn valid_recovered_audio(path: &Path) -> bool {
    path.is_file() && validate_recovered_track(path, ffmpeg::media::Type::Audio).is_ok()
}

fn replace_file(src: &Path, dst: &Path) -> Result<(), RecoveryError> {
    if dst.exists() {
        std::fs::remove_file(dst).map_err(RecoveryError::Io)?;
    }

    std::fs::rename(src, dst).map_err(RecoveryError::Io)
}

#[cfg(test)]
mod instant_cleanup_tests {
    use super::*;
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use std::{cell::Cell, fs, io};

    fn playable_instant_project() -> tempfile::TempDir {
        instant_project_with_frames(60)
    }

    fn instant_project_with_frames(frames: u64) -> tempfile::TempDir {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let display = directory.path().join("content/display");
        let mut encoder = SegmentedVideoEncoder::init(
            display,
            cap_media_info::VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 320,
                height: 240,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(30, 1),
            },
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(1),
                ..Default::default()
            },
        )
        .unwrap();
        for index in 0..frames {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 320, 240);
            frame.data_mut(0).fill(32 + index as u8);
            frame.data_mut(1).fill(128);
            encoder
                .queue_frame(frame, Duration::from_micros(index * 1_000_000 / 30))
                .unwrap();
        }
        encoder.finish().unwrap();
        assert!(!encoder.completed_segments().is_empty());
        drop(encoder);
        directory
    }

    fn save_instant_status(project: &Path, state: cap_project::InstantRecordingMeta) {
        RecordingMeta {
            platform: None,
            project_path: project.to_path_buf(),
            pretty_name: "Salvage test".into(),
            sharing: None,
            inner: RecordingMetaInner::Instant(state),
            upload: None,
        }
        .save_for_project()
        .unwrap();
    }

    #[test]
    fn both_finalizers_recheck_hard_links_before_changing_the_project() {
        let root = tempfile::tempdir().unwrap();
        let studio = needs_remux_tests::needs_remux_project(root.path(), "Studio.cap", 2);
        let instant = playable_instant_project();
        let instant = instant.path();
        save_instant_status(
            instant,
            cap_project::InstantRecordingMeta::InProgress { recording: false },
        );
        let content = instant.join("content");
        let output = content.join("output.mp4");
        let finalize_instant = || {
            RecoveryManager::finalize_instant_output(
                &content.join("display"),
                &content.join("audio"),
                &output,
            )
        };
        for project in [instant, &studio] {
            drop(RecoveryLock::acquire(project).unwrap());
        }
        for name in ["recording-meta.json", ".recovery.lock"] {
            let instant_link = root.path().join("instant-link");
            let studio_link = root.path().join("studio-link");
            fs::hard_link(instant.join(name), &instant_link).unwrap();
            fs::hard_link(studio.join(name), &studio_link).unwrap();
            let before = [instant, &studio].map(|path| recovery_snapshot(path).unwrap());
            assert!(matches!(
                finalize_instant(),
                Err(RecoveryError::Validation(_))
            ));
            assert!(matches!(
                RecoveryManager::remux_if_needed(&studio),
                Err(RecoveryError::Validation(_))
            ));
            assert!(!output.exists());
            assert_eq!(
                before,
                [instant, &studio].map(|path| recovery_snapshot(path).unwrap())
            );
            fs::remove_file(instant_link).unwrap();
            fs::remove_file(studio_link).unwrap();
        }
        finalize_instant().unwrap();
        RecoveryManager::validate_instant_output(instant, false).unwrap();
        assert!(RecoveryManager::remux_if_needed(&studio).unwrap());
    }

    #[test]
    fn partial_recovery_never_replaces_an_existing_instant_movie() {
        for pending in [false, true] {
            let directory = instant_project_with_frames(200);
            let project = directory.path();
            save_instant_status(
                project,
                cap_project::InstantRecordingMeta::InProgress { recording: false },
            );
            let content = project.join("content");
            let display = content.join("display");
            let output = content.join("output.mp4");
            let recover = || {
                RecoveryManager::finalize_instant_output(&display, &content.join("audio"), &output)
            };
            recover().unwrap();
            RecoveryManager::validate_instant_output(project, false).unwrap();
            let original = blake3::hash(&fs::read(&output).unwrap());
            let mut fragments =
                RecoveryManager::find_complete_fragments_with_init(&display).fragments;
            let last = fragments.pop().unwrap();
            assert!(!fragments.is_empty());
            let held = project.join("held.m4s");
            fs::rename(&last, &held).unwrap();
            if pending {
                fs::write(display.join("segment_999.m4s.tmp"), [0u8; 21]).unwrap();
            }
            let before = recovery_snapshot(project).unwrap();
            let result = recover();
            assert_eq!(blake3::hash(&fs::read(&output).unwrap()), original);
            assert!(result.is_err());
            assert_eq!(recovery_snapshot(project).unwrap(), before);
            assert!(!crate::instant_video::is_incomplete(project).unwrap());
            assert!(!project.join(".instant-video-omitted").exists());
            assert!(
                fs::read_dir(project)
                    .unwrap()
                    .all(|entry| !is_recovery_workspace(&entry.unwrap().file_name()))
            );
            fs::rename(held, last).unwrap();
            recover().unwrap();
            RecoveryManager::validate_instant_output(project, false).unwrap();
            assert!(!crate::instant_video::is_incomplete(project).unwrap());
        }
    }

    #[test]
    fn restarted_instant_video_distinguishes_an_omitted_tail_from_a_pending_one() {
        let directory = instant_project_with_frames(200);
        let project = directory.path();
        let content = project.join("content");
        let display = content.join("display");
        let restarted = display.join("respawn-1");
        fs::create_dir(&restarted).unwrap();
        for entry in fs::read_dir(&display).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), restarted.join(entry.file_name())).unwrap();
            }
        }
        let output = content.join("output.mp4");
        let recover =
            || RecoveryManager::finalize_instant_output(&display, &content.join("audio"), &output);
        let last = RecoveryManager::find_complete_fragments_with_init(&restarted)
            .fragments
            .pop()
            .unwrap();
        let held = project.join("held.m4s");
        fs::rename(&last, &held).unwrap();
        recover().unwrap();
        let partial = blake3::hash(&fs::read(&output).unwrap());
        assert!(crate::instant_video::is_incomplete(project).unwrap());
        assert!(crate::instant_video::require_uploadable(&content).is_err());
        fs::rename(&held, last.with_extension("m4s.tmp")).unwrap();
        recover().unwrap();
        let full = blake3::hash(&fs::read(&output).unwrap());
        assert_ne!(partial, full);
        assert!(!crate::instant_video::is_incomplete(project).unwrap());
        fs::rename(last.with_extension("m4s.tmp"), held).unwrap();
        assert!(recover().is_err());
        assert_eq!(blake3::hash(&fs::read(&output).unwrap()), full);
        assert!(!crate::instant_video::is_incomplete(project).unwrap());
    }

    #[test]
    fn clean_instant_rebuild_can_replace_its_shortened_movie() {
        let directory = instant_project_with_frames(200);
        let project = directory.path();
        save_instant_status(
            project,
            cap_project::InstantRecordingMeta::InProgress { recording: false },
        );
        let content = project.join("content");
        let display = content.join("display");
        let output = content.join("output.mp4");
        let recover =
            || RecoveryManager::finalize_instant_output(&display, &content.join("audio"), &output);
        let mut fragments = RecoveryManager::find_complete_fragments_with_init(&display).fragments;
        let last = fragments.pop().unwrap();
        assert!(!fragments.is_empty());
        let held = project.join("held.m4s");
        fs::rename(&last, &held).unwrap();
        recover().unwrap();
        let short = blake3::hash(&fs::read(&output).unwrap());
        assert!(crate::instant_video::is_incomplete(project).unwrap());
        fs::rename(held, last).unwrap();
        recover().unwrap();
        RecoveryManager::validate_instant_output(project, false).unwrap();
        assert_ne!(blake3::hash(&fs::read(&output).unwrap()), short);
        assert!(!crate::instant_video::is_incomplete(project).unwrap());
    }

    #[test]
    fn recovered_tail_warning_follows_only_the_shortened_movie() {
        for missing_last in [true, false] {
            let directory = instant_project_with_frames(200);
            let project = directory.path();
            let content = project.join("content");
            let output = content.join("output.mp4");
            let display = content.join("display");
            let audio = content.join("audio");
            let mut fragments =
                RecoveryManager::find_complete_fragments_with_init(&display).fragments;
            let last = fragments.pop().unwrap();
            let pending = if missing_last {
                fragments.pop().unwrap()
            } else {
                last.clone()
            };
            assert!(!fragments.is_empty());
            let held = project.join("held");
            if missing_last {
                fs::rename(&last, &held).unwrap();
            }
            let temporary = pending.with_extension("m4s.tmp");
            fs::rename(&pending, &temporary).unwrap();
            RecoveryManager::finalize_instant_output(&display, &audio, &output).unwrap();
            assert_eq!(
                crate::instant_video::is_incomplete(project).unwrap(),
                missing_last
            );
            assert!(!crate::instant_audio::is_incomplete(project).unwrap());
            RecoveryManager::validate_instant_output(project, false).unwrap();
            fs::rename(&temporary, &pending).unwrap();
            if missing_last {
                fs::rename(&held, &last).unwrap();
                assert!(crate::instant_video::require_uploadable(&content).is_err());
                let short = project.join("short.mp4");
                fs::rename(&output, &short).unwrap();
                RecoveryManager::finalize_instant_output(&display, &audio, &output).unwrap();
                assert!(!crate::instant_video::is_incomplete(project).unwrap());
                assert_ne!(fs::read(&output).unwrap(), fs::read(&short).unwrap());
            }
        }
    }

    #[test]
    fn local_salvage_keeps_failed_metadata_and_does_not_reseal() {
        for failure in [
            crate::instant_audio::INCOMPLETE_MESSAGE,
            crate::instant_video::INCOMPLETE_MESSAGE,
            "Audio and video are incomplete. The recording was saved locally only.",
        ] {
            let directory = playable_instant_project();
            let project = directory.path();
            let content = project.join("content");
            let output = content.join("output.mp4");
            let display = content.join("display");
            let audio = content.join("audio");
            save_instant_status(
                project,
                cap_project::InstantRecordingMeta::Failed {
                    error: failure.into(),
                },
            );
            fs::write(content.join(".instant-video-incomplete"), b"warning").unwrap();
            let before = recovery_snapshot(project).unwrap();
            assert!(matches!(
                RecoveryManager::finalize_instant_output(&display, &audio, &output),
                Err(RecoveryError::RequiredTrackFailure(_))
            ));
            assert!(!output.exists());
            let path = RecoveryManager::salvage_instant_output(&display, &audio, &output, failure)
                .unwrap();
            assert_eq!(path, output);
            validate_recovered_track(&path, ffmpeg::media::Type::Video).unwrap();
            let mut after = recovery_snapshot(project).unwrap();
            assert!(after.remove(Path::new("content/output.mp4")).is_some());
            assert_eq!(before, after);
            let bytes = fs::read(&output).unwrap();
            assert!(
                RecoveryManager::salvage_instant_output(&display, &audio, &output, failure)
                    .is_err()
            );
            assert_eq!(fs::read(&output).unwrap(), bytes);
        }
    }

    #[test]
    fn local_salvage_requires_exact_failed_status_and_clean_diagnostics() {
        let directory = playable_instant_project();
        let project = directory.path();
        let display = project.join("content/display");
        let audio = project.join("content/audio");
        let output = project.join("content/output.mp4");
        let reason = crate::instant_video::INCOMPLETE_MESSAGE;
        let try_save =
            |msg: &str| RecoveryManager::salvage_instant_output(&display, &audio, &output, msg);
        assert!(try_save(reason).is_err());
        for state in [
            cap_project::InstantRecordingMeta::InProgress { recording: true },
            cap_project::InstantRecordingMeta::Complete {
                fps: 30,
                sample_rate: None,
            },
            cap_project::InstantRecordingMeta::Failed {
                error: "other".into(),
            },
            cap_project::InstantRecordingMeta::Failed {
                error: crate::instant_audio::INCOMPLETE_MESSAGE.into(),
            },
        ] {
            save_instant_status(project, state);
            let before = recovery_snapshot(project).unwrap();
            assert!(try_save(reason).is_err());
            assert!(try_save("other").is_err());
            assert_eq!(before, recovery_snapshot(project).unwrap());
        }
        save_instant_status(
            project,
            cap_project::InstantRecordingMeta::Failed {
                error: reason.into(),
            },
        );
        assert!(
            RecoveryManager::salvage_instant_output(
                &display,
                &audio,
                &project.join("content/other.mp4"),
                reason
            )
            .is_err()
        );
        let diagnostics = project.join("recording-diagnostics.json");
        fs::write(
            &diagnostics,
            br#"{"segments":[{"trackFailures":["video"]}]}"#,
        )
        .unwrap();
        assert!(matches!(
            try_save(reason),
            Err(RecoveryError::RequiredTrackFailure(_))
        ));
        fs::remove_file(diagnostics).unwrap();
        let interrupted = project.join(RECOVERY_PUBLICATION);
        fs::write(&interrupted, b"retain").unwrap();
        assert!(try_save(reason).is_err());
        assert_eq!(fs::read(&interrupted).unwrap(), b"retain");
        fs::remove_file(interrupted).unwrap();
        fs::create_dir(&audio).unwrap();
        assert!(try_save(reason).is_err());
        fs::remove_dir(&audio).unwrap();
        assert!(!output.exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(project.join("missing"), &output).unwrap();
            assert!(try_save(reason).is_err());
            assert!(output.is_symlink());
            assert!(!project.join("missing").exists());
        }
    }

    #[test]
    fn local_salvage_never_releases_the_recorders_lock() {
        let root = tempfile::tempdir().unwrap();
        let source = playable_instant_project();
        let project = root.path().join("failed.cap");
        fs::rename(source.path(), &project).unwrap();
        let owner = RecordingLock::acquire(&project).unwrap();
        let content = project.join("content");
        let reason = crate::instant_video::INCOMPLETE_MESSAGE;
        let salvage = || {
            RecoveryManager::salvage_instant_output(
                &content.join("display"),
                &content.join("audio"),
                &content.join("output.mp4"),
                reason,
            )
        };
        let locks = root.path().join(".recording-locks");
        let lock_count = || fs::read_dir(&locks).map_or(0, |entries| entries.count());
        assert_eq!(lock_count(), 1);
        save_instant_status(
            &project,
            cap_project::InstantRecordingMeta::InProgress { recording: true },
        );
        assert!(salvage().is_err());
        assert!(!project.join(".recovery.lock").exists());
        assert_eq!(lock_count(), 1);
        save_instant_status(
            &project,
            cap_project::InstantRecordingMeta::Failed {
                error: reason.into(),
            },
        );
        let writer = crate::instant_video::Writer::register(&content);
        assert!(salvage().is_err());
        assert!(!project.join(".recovery.lock").exists());
        assert_eq!(lock_count(), 1);
        drop(writer);
        let original = fs::read(project.join("recording-meta.json")).unwrap();
        assert_eq!(salvage().unwrap(), content.join("output.mp4"));
        assert_eq!(
            fs::read(project.join("recording-meta.json")).unwrap(),
            original
        );
        assert_eq!(lock_count(), 1);
        drop(owner);
        assert_eq!(lock_count(), 0);
    }

    #[test]
    fn local_salvage_checks_missing_audio_against_intent() {
        let directory = playable_instant_project();
        let project = directory.path();
        let content = project.join("content");
        let output = content.join("output.mp4");
        let salvage = |reason: &str| {
            save_instant_status(
                project,
                cap_project::InstantRecordingMeta::Failed {
                    error: reason.into(),
                },
            );
            RecoveryManager::salvage_instant_output(
                &content.join("display"),
                &content.join("audio"),
                &output,
                reason,
            )
        };
        for (name, intent) in [
            ("tauri-upload.json", r#"{"required_audio":true}"#),
            ("instant-upload.json", r#"{"requested_audio":true}"#),
        ] {
            let file = project.join(name);
            fs::write(&file, intent).unwrap();
            assert!(salvage(crate::instant_video::INCOMPLETE_MESSAGE).is_err());
            assert!(!output.exists());
            assert!(!project.join(".recovery.lock").exists());
            assert_eq!(fs::read_to_string(&file).unwrap(), intent);
            fs::remove_file(file).unwrap();
        }
        let intent = project.join("instant-upload.json");
        fs::write(&intent, br#"{"requested_audio":"unknown"}"#).unwrap();
        assert!(salvage(crate::instant_audio::INCOMPLETE_MESSAGE).is_err());
        assert!(!output.exists());
        let requested = br#"{"requested_audio":true}"#;
        fs::write(&intent, requested).unwrap();
        assert_eq!(
            salvage(crate::instant_audio::INCOMPLETE_MESSAGE).unwrap(),
            output
        );
        assert_eq!(fs::read(intent).unwrap(), requested);
    }

    #[test]
    fn local_salvage_publication_never_replaces_a_new_output() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("staged/content/output.mp4");
        let dst = root.path().join("content/output.mp4");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(&src, b"validated").unwrap();
        let pin = SalvageDirectory::pin(&dst).unwrap();
        fs::write(&dst, b"winner").unwrap();
        assert!(pin.publish(&src, &dst).is_err());
        assert_eq!(fs::read(&dst).unwrap(), b"winner");
        assert_eq!(fs::read(&src).unwrap(), b"validated");
    }

    #[cfg(unix)]
    #[test]
    fn local_salvage_publication_rejects_swapped_directories_and_links() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let staged = root.path().join("staged/content");
        let content = root.path().join("content");
        let outside = root.path().join("outside");
        for dir in [&staged, &content, &outside] {
            fs::create_dir_all(dir).unwrap();
        }
        let src = staged.join("output.mp4");
        let dst = content.join("output.mp4");
        fs::write(&src, b"validated").unwrap();
        let pin = SalvageDirectory::pin(&dst).unwrap();
        let moved = root.path().join("moved");
        fs::rename(&content, &moved).unwrap();
        symlink(&outside, &content).unwrap();
        assert!(pin.publish(&src, &dst).is_err());
        assert!(!outside.join("output.mp4").exists());
        fs::remove_file(&content).unwrap();
        fs::create_dir(&content).unwrap();
        assert!(pin.publish(&src, &dst).is_err());
        assert!(!dst.exists());
        assert!(!moved.join("output.mp4").exists());
        let pin = SalvageDirectory::pin(&dst).unwrap();
        symlink(outside.join("missing"), &dst).unwrap();
        assert!(pin.publish(&src, &dst).is_err());
        assert!(dst.is_symlink());
        assert!(!outside.join("missing").exists());
        assert_eq!(fs::read(&src).unwrap(), b"validated");
    }

    fn refuse_workspace_cleanup(workspace: &Path) -> io::Result<()> {
        assert!(workspace.is_dir());
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "injected workspace cleanup failure",
        ))
    }

    #[test]
    fn existing_instant_validation_is_read_only_and_requires_requested_audio() {
        let directory = playable_instant_project();
        let project = directory.path();
        let output = project.join("content/output.mp4");
        RecoveryManager::finalize_instant_output(
            &project.join("content/display"),
            &project.join("content/audio"),
            &output,
        )
        .unwrap();
        let before = recovery_snapshot(project).unwrap();
        assert_eq!(
            RecoveryManager::validate_instant_output(project, false).unwrap(),
            output
        );
        assert!(RecoveryManager::validate_instant_output(project, true).is_err());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        fs::write(&output, b"invalid media retained for repair").unwrap();
        let before = recovery_snapshot(project).unwrap();
        assert!(RecoveryManager::validate_instant_output(project, false).is_err());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
    }

    fn retained_workspace(project: &Path) -> PathBuf {
        let workspaces: Vec<_> = fs::read_dir(project)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.is_dir()
                    && path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".recovery-")
            })
            .collect();
        assert_eq!(workspaces.len(), 1);
        workspaces.into_iter().next().unwrap()
    }

    #[test]
    fn pending_instant_replaces_a_longer_staged_movie_without_trailing_bytes() {
        let directory = playable_instant_project();
        let project = directory.path();
        let content = project.join("content");
        let display = content.join("display");
        let output = content.join("output.mp4");
        fs::write(display.join("segment_99999.m4s.tmp"), b"torn").unwrap();
        let prior = vec![0xab; 4 * 1024 * 1024];
        fs::write(&output, &prior).unwrap();
        RecoveryManager::finalize_instant_output_with_completion(
            &display,
            &content.join("audio"),
            &output,
            Some((project.to_path_buf(), false)),
        )
        .unwrap();
        let movie = fs::read(&output).unwrap();
        assert!(movie.len() < prior.len());
        assert!(!movie.ends_with(&prior[..1024]));
        validate_recovered_track(&output, ffmpeg::media::Type::Video).unwrap();
        assert!(
            fs::read_dir(project)
                .unwrap()
                .all(|entry| !is_recovery_workspace(&entry.unwrap().file_name()))
        );
    }

    #[test]
    fn pending_instant_failed_video_checks_leave_no_generated_movies() {
        for respawn in [true, false] {
            let directory = playable_instant_project();
            let project = directory.path();
            let content = project.join("content");
            let display = content.join("display");
            let damaged = if respawn {
                let group = display.join("respawn-1");
                fs::create_dir(&group).unwrap();
                for entry in fs::read_dir(&display).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_file() {
                        fs::copy(entry.path(), group.join(entry.file_name())).unwrap();
                    }
                }
                group
            } else {
                display.clone()
            };
            super::sound_without_picture_tests::blank_fragment_payloads(&damaged);
            fs::write(display.join("segment_99999.m4s.tmp"), b"torn").unwrap();
            let before = recovery_snapshot(project).unwrap();
            for _ in 0..2 {
                let error = RecoveryManager::finalize_instant_output_with(
                    &display,
                    &content.join("audio"),
                    &content.join("output.mp4"),
                    (!respawn).then(|| (project.to_path_buf(), false)),
                    None,
                    |_, _| panic!("invalid video must not reach publication"),
                    |_| panic!("expected guarded cleanup"),
                )
                .unwrap_err();
                assert!(
                    matches!(
                        error,
                        RecoveryError::VideoConcat(_)
                            | RecoveryError::UnplayableVideo(_)
                            | RecoveryError::Validation(_)
                    ),
                    "{error:?}"
                );
                assert_eq!(recovery_snapshot(project).unwrap(), before);
                assert!(
                    fs::read_dir(project)
                        .unwrap()
                        .all(|entry| !is_recovery_workspace(&entry.unwrap().file_name())),
                    "generated movies left after validation failed (respawn={respawn}): {error}"
                );
            }
        }
    }

    #[test]
    fn pending_instant_publication_failure_retires_only_the_unchanged_movie() {
        for case in ["new", "prior", "replaced", "edited", "extra", "interrupted"] {
            let directory = playable_instant_project();
            let project = directory.path();
            let content = project.join("content");
            let display = content.join("display");
            let output = content.join("output.mp4");
            fs::write(display.join("segment_99999.m4s.tmp"), b"torn").unwrap();
            if matches!(case, "prior" | "interrupted") {
                fs::write(&output, b"original").unwrap();
            }
            let before = recovery_snapshot(project).unwrap();
            let error = RecoveryManager::finalize_instant_output_with(
                &display,
                &content.join("audio"),
                &output,
                (case == "prior").then(|| (project.to_path_buf(), false)),
                None,
                |source, _| {
                    validate_recovered_track(source, ffmpeg::media::Type::Video).unwrap();
                    match case {
                        "replaced" => {
                            fs::rename(source, project.join("moved.mp4"))?;
                            fs::write(source, b"replacement")?;
                        }
                        "edited" => fs::write(source, b"edited")?,
                        "extra" => fs::write(source.with_file_name("other.mp4"), b"extra")?,
                        "interrupted" => fs::rename(&output, project.join("moved.mp4"))?,
                        _ => {}
                    }
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "refused publication",
                    ))
                },
                |_| panic!("expected guarded cleanup"),
            )
            .unwrap_err();
            assert!(matches!(error, RecoveryError::Io(error)
                if error.kind() == io::ErrorKind::PermissionDenied && error.to_string() == "refused publication"));
            if case != "interrupted" {
                assert_eq!(recovery_snapshot(project).unwrap(), before);
            }
            if matches!(case, "new" | "prior") {
                assert!(
                    fs::read_dir(project)
                        .unwrap()
                        .all(|entry| !is_recovery_workspace(&entry.unwrap().file_name()))
                );
                continue;
            }
            let workspace = retained_workspace(project);
            let staged = workspace.join("content/output.mp4");
            match case {
                "replaced" => {
                    assert_eq!(fs::read(staged).unwrap(), b"replacement");
                    validate_recovered_track(
                        &project.join("moved.mp4"),
                        ffmpeg::media::Type::Video,
                    )
                    .unwrap();
                }
                "edited" => assert_eq!(fs::read(staged).unwrap(), b"edited"),
                "extra" => {
                    assert!(!staged.exists());
                    assert_eq!(
                        fs::read(staged.with_file_name("other.mp4")).unwrap(),
                        b"extra"
                    );
                }
                "interrupted" => {
                    assert_eq!(
                        fs::read(workspace.join("original-output.mp4")).unwrap(),
                        b"original"
                    );
                    validate_recovered_track(&staged, ffmpeg::media::Type::Video).unwrap();
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn cleanup_failure_does_not_fail_published_instant_output() {
        for completed in [false, true] {
            let directory = playable_instant_project();
            let project = directory.path();
            let output = project.join("content/output.mp4");
            let before = recovery_snapshot(project).unwrap();
            let cleanup_attempted = Cell::new(false);
            let result = RecoveryManager::finalize_instant_output_with(
                &project.join("content/display"),
                &project.join("content/audio"),
                &output,
                completed.then(|| (project.to_path_buf(), false)),
                None,
                |source, destination| fs::rename(source, destination),
                |workspace| {
                    cleanup_attempted.set(true);
                    refuse_workspace_cleanup(workspace)
                },
            )
            .unwrap();

            assert_eq!(result, output);
            assert!(cleanup_attempted.get());
            validate_recovered_track(&output, ffmpeg::media::Type::Video).unwrap();
            assert!(
                !retained_workspace(project)
                    .join("content/output.mp4")
                    .exists()
            );
            let mut after = recovery_snapshot(project).unwrap();
            assert!(after.remove(Path::new("content/output.mp4")).is_some());
            assert_eq!(after, before);
        }
    }

    #[test]
    fn cleanup_failure_preserves_instant_validation_error() {
        for completed in [false, true] {
            let directory = playable_instant_project();
            let project = directory.path();
            let audio = project.join("content/audio");
            fs::create_dir(&audio).unwrap();
            let before = recovery_snapshot(project).unwrap();
            let output = project.join("content/output.mp4");
            let cleanup_attempted = Cell::new(false);
            let error = RecoveryManager::finalize_instant_output_with(
                &project.join("content/display"),
                &audio,
                &output,
                completed.then(|| (project.to_path_buf(), true)),
                None,
                |_, _| panic!("invalid recording must not reach publication"),
                |workspace| {
                    cleanup_attempted.set(true);
                    refuse_workspace_cleanup(workspace)
                },
            )
            .unwrap_err();

            assert!(cleanup_attempted.get());
            assert!(matches!(error, RecoveryError::Validation(message)
                if message == "Required Instant audio has no recoverable fragments"));
            assert!(!output.exists());
            assert!(retained_workspace(project).is_dir());
            assert_eq!(recovery_snapshot(project).unwrap(), before);
        }
    }

    #[test]
    fn cleanup_failure_preserves_instant_publication_error() {
        for completed in [false, true] {
            let directory = playable_instant_project();
            let project = directory.path();
            let output = project.join("content/output.mp4");
            let before = recovery_snapshot(project).unwrap();
            let publication_attempted = Cell::new(false);
            let cleanup_attempted = Cell::new(false);
            let error = RecoveryManager::finalize_instant_output_with(
                &project.join("content/display"),
                &project.join("content/audio"),
                &output,
                completed.then(|| (project.to_path_buf(), false)),
                None,
                |source, destination| {
                    assert_eq!(destination, output);
                    validate_recovered_track(source, ffmpeg::media::Type::Video).unwrap();
                    publication_attempted.set(true);
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "injected publication failure",
                    ))
                },
                |workspace| {
                    cleanup_attempted.set(true);
                    refuse_workspace_cleanup(workspace)
                },
            )
            .unwrap_err();

            assert!(publication_attempted.get());
            assert!(cleanup_attempted.get());
            assert!(matches!(error, RecoveryError::Io(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    && error.to_string() == "injected publication failure"));
            assert!(!output.exists());
            assert!(
                retained_workspace(project)
                    .join("content/output.mp4")
                    .is_file()
            );
            assert_eq!(recovery_snapshot(project).unwrap(), before);
        }
    }
}

#[cfg(test)]
mod clean_studio_snapshot_tests {
    use super::*;
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use std::{cell::Cell, cell::RefCell, fs, io};

    fn wait_for_recovery_lock(project: &Path) -> RecoveryLock {
        let started = Instant::now();
        loop {
            match RecoveryLock::acquire(project) {
                Ok(lock) => return lock,
                Err(error) => {
                    assert!(started.elapsed() < Duration::from_secs(5), "{error}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    const DISPLAY: &str = "content/segments/segment-0/display";
    const FRAGMENT: &str = "content/segments/segment-0/display/segment_001.m4s";
    const OUTPUT: &str = "content/segments/segment-0/display.mp4";

    fn playable_studio_project(status: StudioRecordingStatus) -> tempfile::TempDir {
        studio_project_with_frames(status, 30, (0..60).map(|index| index * 1_000_000 / 30))
    }

    fn studio_project_with_frames(
        status: StudioRecordingStatus,
        frame_rate: u32,
        frame_times_us: impl IntoIterator<Item = u64>,
    ) -> tempfile::TempDir {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let mut encoder = SegmentedVideoEncoder::init(
            project.join(DISPLAY),
            cap_media_info::VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 320,
                height: 240,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(frame_rate as i32, 1),
            },
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(1),
                ..Default::default()
            },
        )
        .unwrap();
        for (index, time_us) in frame_times_us.into_iter().enumerate() {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 320, 240);
            frame.data_mut(0).fill(32 + index as u8);
            frame.data_mut(1).fill(128);
            encoder
                .queue_frame(frame, Duration::from_micros(time_us))
                .unwrap();
        }
        encoder.finish().unwrap();
        drop(encoder);
        assert!(project.join(FRAGMENT).is_file());
        RecordingMeta {
            platform: None,
            project_path: project.to_path_buf(),
            pretty_name: "Snapshot finalization fixture".into(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: vec![MultipleSegment {
                        display: VideoMeta {
                            path: OUTPUT.into(),
                            fps: frame_rate,
                            start_time: None,
                            device_id: None,
                        },
                        camera: None,
                        mic: None,
                        system_audio: None,
                        cursor: None,
                        keyboard: None,
                        display_notch: None,
                        audio_only: false,
                        cursor_shape_version: None,
                    }],
                    cursors: Cursors::default(),
                    status: Some(status),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
        }
        .save_for_project()
        .unwrap();
        ProjectConfiguration::default().write(project).unwrap();
        fs::write(
            project.join("recording-diagnostics.json"),
            br#"{"version":2,"segments":[{"trackFailures":[]}]}"#,
        )
        .unwrap();
        directory
    }

    fn add_fragmented_audio(project: &Path, name: &str, blocks: i64) -> PathBuf {
        use cap_enc_ffmpeg::fragmented_audio::FragmentedAudioFile;
        use ffmpeg::{ChannelLayout, format::Sample, format::sample::Type};

        let path = project.join(format!("content/segments/segment-0/{name}.m4a"));
        let mut encoder = FragmentedAudioFile::init(
            path.clone(),
            cap_media_info::AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1),
        )
        .unwrap();
        for block in 0..blocks {
            let mut frame =
                ffmpeg::frame::Audio::new(Sample::F32(Type::Packed), 1024, ChannelLayout::MONO);
            frame.set_rate(48_000);
            frame.set_pts(Some(block * 1024));
            for (index, value) in frame.data_mut(0)[..4096].chunks_exact_mut(4).enumerate() {
                let position = (block * 1024) as f32 + index as f32;
                let sample = (position * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.25;
                value.copy_from_slice(&sample.to_ne_bytes());
            }
            encoder
                .queue_frame(
                    frame,
                    Duration::from_secs_f64(block as f64 * 1024.0 / 48_000.0),
                )
                .unwrap();
        }
        encoder.finish().unwrap().unwrap();
        path
    }

    fn respawn_only_studio_project() -> tempfile::TempDir {
        let directory = playable_studio_project(StudioRecordingStatus::InProgress);
        let project = directory.path();
        let display = project.join(DISPLAY);
        RecoveryManager::finalize_to_progressive_mp4(
            &display,
            &project.join("content/segments/segment-0/camera.mp4"),
        )
        .unwrap();
        let init = fs::read(display.join("init.mp4")).unwrap();
        let fragment = fs::read(project.join(FRAGMENT)).unwrap();
        let successful = project.join("successful-muxer");
        fs::rename(&display, &successful).unwrap();
        fs::create_dir(&display).unwrap();
        fs::write(display.join("init.mp4"), init).unwrap();
        fs::write(display.join("segment_001.m4s.tmp"), &fragment[..24]).unwrap();
        fs::write(
            display.join("manifest.json"),
            br#"{"version":5,"type":"m4s_segments","init_segment":"init.mp4","segments":[{"path":"segment_001.m4s","is_complete":false}]}"#,
        )
        .unwrap();
        fs::rename(successful, display.join("respawn-1")).unwrap();
        add_fragmented_audio(project, "audio-input", 94);
        directory
    }

    #[test]
    fn respawn_only_studio_recovery_preserves_video_camera_and_audio() {
        let directory = respawn_only_studio_project();
        let project = directory.path();
        let camera = project.join("content/segments/segment-0/camera.mp4");
        let packets = |path: &Path| {
            ffmpeg::format::input(path)
                .unwrap()
                .packets()
                .map(|(_, packet)| packet.data().unwrap().to_vec())
                .collect::<Vec<_>>()
        };
        let expected = packets(&camera);
        assert_eq!(expected.len(), 60);
        let audio = project.join("content/segments/segment-0/audio-input.m4a");
        let expected_audio = packets(&audio);
        assert!(!expected_audio.is_empty());
        let before = recovery_snapshot(project).unwrap();
        let recording = RecoveryManager::inspect_recording(project)
            .expect("Completed respawn footage must be offered for recovery");
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        let recovered = RecoveryManager::recover(&recording).unwrap();
        assert_eq!(packets(&project.join(OUTPUT)), expected);
        assert_eq!(packets(&camera), expected);
        assert_eq!(packets(&audio), expected_audio);
        assert!(valid_recovered_audio(&audio));
        assert!(matches!(
            recovered.meta.status(),
            StudioRecordingStatus::Complete
        ));
        let StudioRecordingMeta::MultipleSegments { inner } = recovered.meta else {
            panic!("Expected segmented Studio metadata");
        };
        assert!(inner.segments[0].camera.is_some());
        assert!(inner.segments[0].mic.is_some());
        ProjectConfiguration::load(project)
            .unwrap()
            .validate()
            .unwrap();
    }

    #[test]
    fn respawn_only_video_finalization_keeps_every_complete_packet() {
        let directory = respawn_only_studio_project();
        let project = directory.path();
        copy_recovery_input(
            &project.join(format!("{DISPLAY}/respawn-1")),
            &project.join(format!("{DISPLAY}/respawn-2")),
        )
        .unwrap();
        RecoveryManager::finalize_to_progressive_mp4(&project.join(DISPLAY), &project.join(OUTPUT))
            .expect("Completed respawn fragments must not require an initial complete fragment");
        validate_recovered_track(&project.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
        let packets = ffmpeg::format::input(&project.join(OUTPUT))
            .unwrap()
            .packets()
            .count();
        assert_eq!(packets, 120);
    }

    #[test]
    fn respawn_only_studio_recovery_salvages_complete_prefix_from_pending_tail() {
        let directory = respawn_only_studio_project();
        let project = directory.path();
        let fragment = project.join(format!("{DISPLAY}/respawn-1/segment_001.m4s"));
        let mut bytes = fs::read(&fragment).unwrap();
        bytes.extend_from_slice(b"\0\0\0\x20moof\0\0");
        fs::write(fragment.with_extension("m4s.tmp"), bytes).unwrap();
        fs::remove_file(fragment).unwrap();
        let manifest = project.join(format!("{DISPLAY}/respawn-1/manifest.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        value["segments"][0]["is_complete"] = false.into();
        fs::write(manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        let before = recovery_snapshot(project).unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        RecoveryManager::recover(&recording).unwrap();
        validate_recovered_track(&project.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
        assert_eq!(
            ffmpeg::format::input(&project.join(OUTPUT))
                .unwrap()
                .packets()
                .count(),
            60
        );
    }

    #[test]
    fn corrupt_respawn_recovery_preserves_original_tracks() {
        let directory = respawn_only_studio_project();
        let project = directory.path();
        fs::write(
            project.join(format!("{DISPLAY}/respawn-1/init.mp4")),
            b"corrupt init",
        )
        .unwrap();
        let before = recovery_snapshot(project).unwrap();
        let recording = RecoveryManager::inspect_recording(project)
            .expect("Respawn fragments must be inspected before full validation");
        assert!(RecoveryManager::recover(&recording).is_err());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        assert!(!project.join(OUTPUT).exists());
    }

    const TORN_FIXTURE_FRAMES: u64 = 200;

    fn torn_fixture() -> (tempfile::TempDir, Vec<PathBuf>) {
        let directory = studio_project_with_frames(
            StudioRecordingStatus::InProgress,
            30,
            (0..TORN_FIXTURE_FRAMES).map(|index| index * 1_000_000 / 30),
        );
        let display = directory.path().join(DISPLAY);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(display.join("manifest.json")).unwrap()).unwrap();
        let fragments: Vec<PathBuf> = manifest["segments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["is_complete"] == true)
            .map(|entry| display.join(entry["path"].as_str().unwrap()))
            .collect();
        assert!(fragments.len() >= 2, "fixture needs at least two fragments");
        (directory, fragments)
    }

    fn tear_fragment(path: &Path) {
        let length = fs::metadata(path).unwrap().len() as usize;
        fs::write(path, vec![0; length]).unwrap();
        assert!(!RecoveryManager::is_m4s_complete(path));
    }

    fn assert_rejects_torn(project: &Path, torn: &Path) {
        let error = validate_recovery_manifests(&project.join("content"), true)
            .expect_err("a torn fragment with media after it must be rejected");
        assert!(
            error
                .to_string()
                .contains(&torn.file_name().unwrap().to_string_lossy().to_string()),
            "{error}"
        );
    }

    #[test]
    fn power_loss_torn_declared_complete_tail_recovers_the_durable_prefix() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        tear_fragment(fragments.last().unwrap());
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::recover(&recording)
            .expect("A torn trailing fragment must not block recovering the frames before it");
        validate_recovered_track(&project.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
        let packets = ffmpeg::format::input(&project.join(OUTPUT))
            .unwrap()
            .packets()
            .count() as u64;
        assert!(
            (1..TORN_FIXTURE_FRAMES).contains(&packets),
            "expected only the durable fragments, got {packets} packets"
        );
    }

    #[test]
    fn torn_declared_complete_fragment_before_a_valid_one_still_fails() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        tear_fragment(&fragments[0]);
        assert_rejects_torn(project, &fragments[0]);
        let before = recovery_snapshot(project).unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        assert!(RecoveryManager::recover(&recording).is_err());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
    }

    #[test]
    fn torn_fragment_before_valid_media_the_manifest_lags_on_still_fails() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        let torn = &fragments[fragments.len() - 2];
        tear_fragment(torn);
        let manifest = project.join(format!("{DISPLAY}/manifest.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        let last = fragments
            .last()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy();
        for entry in value["segments"].as_array_mut().unwrap() {
            if entry["path"] == last.as_ref() {
                entry["is_complete"] = false.into();
            }
        }
        fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        assert_rejects_torn(project, torn);
        let before = recovery_snapshot(project).unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        assert!(RecoveryManager::recover(&recording).is_err());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
    }

    #[test]
    fn torn_tail_followed_by_salvageable_pending_fragment_still_fails() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        let torn = fragments.last().unwrap();
        let salvageable = fs::read(&fragments[0]).unwrap();
        tear_fragment(torn);
        fs::write(
            project.join(format!("{DISPLAY}/segment_999.m4s.tmp")),
            salvageable,
        )
        .unwrap();
        assert_rejects_torn(project, torn);
    }

    #[test]
    fn torn_tail_before_a_later_recording_segment_with_media_still_fails() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        let torn = fragments.last().unwrap();
        tear_fragment(torn);
        let later = project.join("content/segments/segment-1/display");
        fs::create_dir_all(&later).unwrap();
        fs::copy(
            project.join(format!("{DISPLAY}/init.mp4")),
            later.join("init.mp4"),
        )
        .unwrap();
        fs::copy(&fragments[0], later.join("segment_001.m4s")).unwrap();
        assert_rejects_torn(project, torn);
        fs::rename(
            later.join("segment_001.m4s"),
            later.join("segment_001.m4s.tmp"),
        )
        .unwrap();
        assert_rejects_torn(project, torn);
    }

    #[test]
    fn torn_tail_before_an_empty_later_recording_segment_recovers() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        tear_fragment(fragments.last().unwrap());
        let later = project.join("content/segments/segment-1/display");
        fs::create_dir_all(&later).unwrap();
        validate_recovery_manifests(&project.join("content"), true)
            .expect("an empty later track directory holds no media to cut around");
        fs::write(later.join("init.mp4"), b"init without any fragment").unwrap();
        validate_recovery_manifests(&project.join("content"), true)
            .expect("an init segment alone holds no recoverable media");
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::recover(&recording)
            .expect("an interrupted resume must not block recovering the earlier footage");
        validate_recovered_track(&project.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
    }

    fn assert_names_fragment(error: &RecoveryError, fragment: &Path) {
        let named = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
        let expected = format!(
            "{}{}{}",
            named(fragment.parent().unwrap()),
            std::path::MAIN_SEPARATOR,
            named(fragment)
        );
        assert!(error.to_string().ends_with(&expected), "{error}");
    }

    fn recovered_packets(project: &Path) -> u64 {
        validate_recovered_track(&project.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
        ffmpeg::format::input(&project.join(OUTPUT))
            .unwrap()
            .packets()
            .count() as u64
    }

    fn complete_fragments(directory: &Path) -> Vec<PathBuf> {
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
        manifest["segments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["is_complete"] == true)
            .map(|entry| directory.join(entry["path"].as_str().unwrap()))
            .collect()
    }

    fn respawned_torn_fixture() -> (tempfile::TempDir, PathBuf) {
        let (directory, _) = torn_fixture();
        let project = directory.path();
        let display = project.join(DISPLAY);
        let successful = project.join("successful-muxer");
        fs::rename(&display, &successful).unwrap();
        fs::create_dir(&display).unwrap();
        fs::copy(successful.join("init.mp4"), display.join("init.mp4")).unwrap();
        fs::write(
            display.join("manifest.json"),
            br#"{"version":5,"type":"m4s_segments","init_segment":"init.mp4","segments":[{"path":"segment_001.m4s","is_complete":false}]}"#,
        )
        .unwrap();
        let respawn = display.join("respawn-1");
        fs::rename(successful, &respawn).unwrap();
        (directory, respawn)
    }

    #[test]
    fn torn_tail_in_the_last_respawned_muxer_recovers_the_durable_prefix() {
        let (directory, respawn) = respawned_torn_fixture();
        let project = directory.path();
        tear_fragment(complete_fragments(&respawn).last().unwrap());
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::recover(&recording)
            .expect("a torn tail in the newest respawned muxer must not block recovery");
        assert!((1..TORN_FIXTURE_FRAMES).contains(&recovered_packets(project)));
    }

    #[test]
    fn torn_tail_in_a_respawned_muxer_before_a_later_one_still_fails() {
        let (directory, respawn) = respawned_torn_fixture();
        let project = directory.path();
        copy_recovery_input(&respawn, &respawn.with_file_name("respawn-2")).unwrap();
        let torn = complete_fragments(&respawn).last().unwrap().clone();
        tear_fragment(&torn);
        let error = validate_recovery_manifests(&project.join("content"), true)
            .expect_err("a torn fragment before a later respawned muxer must be rejected");
        assert_names_fragment(&error, &torn);
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        assert!(RecoveryManager::recover(&recording).is_err());
    }

    #[test]
    fn torn_tail_in_the_last_respawned_muxer_before_a_later_recording_segment_still_fails() {
        let (directory, respawn) = respawned_torn_fixture();
        let project = directory.path();
        let fragments = complete_fragments(&respawn);
        let torn = fragments.last().unwrap();
        tear_fragment(torn);
        let later = project.join("content/segments/segment-1/display");
        fs::create_dir_all(&later).unwrap();
        fs::copy(respawn.join("init.mp4"), later.join("init.mp4")).unwrap();
        fs::copy(&fragments[0], later.join("segment_001.m4s")).unwrap();
        assert_rejects_torn(project, torn);
    }

    #[test]
    fn torn_tail_of_a_track_with_respawned_muxers_still_fails() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        let torn = fragments.last().unwrap();
        tear_fragment(torn);
        fs::create_dir(project.join(DISPLAY).join("respawn-1")).unwrap();
        assert_rejects_torn(project, torn);
    }

    #[test]
    fn short_respawned_fragment_that_still_parses_is_not_skipped() {
        let (directory, respawn) = respawned_torn_fixture();
        let project = directory.path();
        let manifest = respawn.join("manifest.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        let last = value["segments"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .rfind(|entry| entry["is_complete"] == true)
            .unwrap();
        let size = last["file_size"].as_u64().unwrap();
        last["file_size"] = (size + 1).into();
        fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        let torn = complete_fragments(&respawn).last().unwrap().clone();
        assert!(RecoveryManager::is_m4s_complete(&torn));
        assert_rejects_torn(project, &torn);
    }

    #[test]
    fn missing_declared_complete_tail_recovers_the_durable_prefix() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        fs::remove_file(fragments.last().unwrap()).unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::recover(&recording)
            .expect("a lost trailing fragment must not block recovering the frames before it");
        assert!((1..TORN_FIXTURE_FRAMES).contains(&recovered_packets(project)));
    }

    #[test]
    fn missing_declared_complete_fragment_before_a_valid_one_still_fails() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        fs::remove_file(&fragments[0]).unwrap();
        assert!(validate_recovery_manifests(&project.join("content"), true).is_err());
        let before = recovery_snapshot(project).unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        assert!(RecoveryManager::recover(&recording).is_err());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
    }

    fn pending_after_torn_tail(marker: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        let torn = fragments.last().unwrap().clone();
        let readable = fs::read(&fragments[0]).unwrap();
        tear_fragment(&torn);
        let pending = project.join(format!("{DISPLAY}/segment_999.m4s.tmp"));
        fs::write(&pending, readable).unwrap();
        if let Some(reason) = marker {
            fs::write(pending.with_extension("tmp.corrupt"), reason).unwrap();
        }
        (directory, torn)
    }

    #[test]
    fn torn_tail_before_a_pending_fragment_the_rescue_skips_is_trimmed() {
        let (directory, _) = pending_after_torn_tail(Some("Input/output error"));
        validate_recovery_manifests(&directory.path().join("content"), true)
            .expect("a pending fragment the rescue never converts holds no media to cut around");
    }

    #[test]
    fn torn_tail_before_a_pending_fragment_beside_its_final_name_recovers() {
        let (directory, _) = pending_after_torn_tail(None);
        let project = directory.path();
        fs::write(
            project.join(format!("{DISPLAY}/segment_999.m4s")),
            vec![0; 512],
        )
        .unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::recover(&recording)
            .expect("a pending fragment the rescue skips must not block recovery");
        assert!((1..TORN_FIXTURE_FRAMES).contains(&recovered_packets(project)));
    }

    #[test]
    fn torn_tail_before_a_truncated_pending_fragment_with_a_prefix_still_fails() {
        let (directory, torn) = pending_after_torn_tail(Some("truncated_fragment"));
        assert_rejects_torn(directory.path(), &torn);
    }

    fn validate_instant_manifests(content: &Path) -> Result<(), RecoveryError> {
        validate_recovery_manifests(content, false)
    }

    #[test]
    fn instant_torn_tail_before_pending_fragments_its_rescue_skips_is_trimmed() {
        let (directory, _) = pending_after_torn_tail(Some("truncated_fragment"));
        validate_instant_manifests(&directory.path().join("content"))
            .expect("the Instant rescue never converts a marked pending fragment");

        let (directory, _) = pending_after_torn_tail(None);
        let pending = directory
            .path()
            .join(format!("{DISPLAY}/segment_999.m4s.tmp"));
        let mut bytes = fs::read(&pending).unwrap();
        bytes.extend_from_slice(b"\0\0\0\x20moof\0\0");
        fs::write(&pending, bytes).unwrap();
        validate_instant_manifests(&directory.path().join("content"))
            .expect("the Instant rescue never converts a pending fragment with a torn end");
    }

    #[test]
    fn instant_torn_tail_before_a_pending_fragment_its_rescue_converts_still_fails() {
        let (directory, torn) = pending_after_torn_tail(None);
        let error = validate_instant_manifests(&directory.path().join("content"))
            .expect_err("a pending fragment the Instant rescue converts follows the torn tail");
        assert_names_fragment(&error, &torn);
    }

    #[test]
    fn torn_display_tail_keeps_longer_tracks_on_the_display_timeline() {
        let (directory, fragments) = torn_fixture();
        let project = directory.path();
        add_fragmented_audio(project, "audio-input", 320);
        tear_fragment(fragments.last().unwrap());
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        let recovered = RecoveryManager::recover(&recording).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = recovered.meta else {
            panic!("Expected segmented Studio metadata");
        };
        let mic = inner.segments[0].mic.as_ref().expect("mic track kept");
        let mic_duration = get_media_duration(&project.join(mic.path.as_str()))
            .unwrap()
            .as_secs_f64();
        let display_duration = get_media_duration(&project.join(OUTPUT))
            .unwrap()
            .as_secs_f64();
        assert!(display_duration + 0.3 < mic_duration);
        let config = ProjectConfiguration::load(project).unwrap();
        config.validate().unwrap();
        let timeline = config.timeline.unwrap();
        assert_eq!(timeline.segments.len(), 1);
        assert_eq!(timeline.segments[0].start, 0.0);
        assert!((timeline.segments[0].end - display_duration).abs() < 0.001);
    }

    #[test]
    fn empty_orphan_segment_directory_recovers_every_real_frame() {
        let directory = playable_studio_project(StudioRecordingStatus::InProgress);
        let project = directory.path();
        fs::create_dir_all(project.join("content/segments/segment-1")).unwrap();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        assert_eq!(recording.recoverable_segments.len(), 1);
        let recovered = RecoveryManager::recover(&recording).unwrap();
        validate_recovered_track(&project.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
        assert_eq!(
            ffmpeg::format::input(&project.join(OUTPUT))
                .unwrap()
                .packets()
                .count(),
            60
        );
        let StudioRecordingMeta::MultipleSegments { inner } = recovered.meta else {
            panic!("Expected segmented Studio metadata");
        };
        assert_eq!(inner.segments.len(), 1);
    }

    fn completed_preparing_fixture(project: &Path) -> CompletedRecording {
        use crate::studio_recording::CleanStoppedStudio;

        let mut metadata = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut metadata.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.segments[0].display.path = DISPLAY.into();
        inner.segments[0].display.start_time = Some(0.0);
        let configuration = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 2.0}],
                    "zoomSegments": []
                }))
                .unwrap(),
            ),
            ..ProjectConfiguration::default()
        };
        metadata.save_for_project().unwrap();
        configuration.write(project).unwrap();
        CompletedRecording {
            project_path: project.to_path_buf(),
            meta: metadata.studio_meta().unwrap().clone(),
            cursor_data: Default::default(),
            clean_stopped: CleanStoppedStudio::for_test(metadata, configuration),
            screen_frames: None,
            screen_stopped_updating_at: None,
        }
    }

    enum PreparingEntryCase {
        Supported,
        EditedConfiguration,
        EditedMetadata,
        WrongStoppedProject,
        StaleAnalysis,
        RequiredTrackFailure,
        HeldRecoveryLock,
    }

    fn assert_preparing_entry_point_matches_ordinary(case: PreparingEntryCase) {
        use super::preparing_observer::PreparingStudioTestTransition;

        let candidate = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let completed = completed_preparing_fixture(candidate.path());
        let ordinary = tempfile::tempdir().unwrap();
        for entry in fs::read_dir(candidate.path()).unwrap() {
            let entry = entry.unwrap();
            copy_recovery_input(&entry.path(), &ordinary.path().join(entry.file_name())).unwrap();
        }
        assert!(recovery_snapshots_same_content(
            &recovery_snapshot(candidate.path()).unwrap(),
            &recovery_snapshot(ordinary.path()).unwrap()
        ));
        let mut candidate_recording = RecoveryManager::inspect_recording(candidate.path()).unwrap();
        let mut ordinary_recording = RecoveryManager::inspect_recording(ordinary.path()).unwrap();
        let alternate = tempfile::tempdir().unwrap();
        let (job, observer) = if matches!(case, PreparingEntryCase::WrongStoppedProject) {
            let mut metadata = RecordingMeta::load_for_project(candidate.path()).unwrap();
            metadata.project_path = alternate.path().to_path_buf();
            let configuration = ProjectConfiguration::load(candidate.path()).unwrap();
            let alternate_completed = CompletedRecording {
                project_path: alternate.path().to_path_buf(),
                meta: metadata.studio_meta().unwrap().clone(),
                cursor_data: Default::default(),
                clean_stopped: crate::studio_recording::CleanStoppedStudio::for_test(
                    metadata,
                    configuration,
                ),
                screen_frames: None,
                screen_stopped_updating_at: None,
            };
            PreparingStudioJob::claim(&alternate_completed, 73).unwrap()
        } else {
            PreparingStudioJob::claim(&completed, 72).unwrap()
        };
        match case {
            PreparingEntryCase::Supported
            | PreparingEntryCase::WrongStoppedProject
            | PreparingEntryCase::HeldRecoveryLock => {}
            PreparingEntryCase::EditedConfiguration => {
                for path in [candidate.path(), ordinary.path()] {
                    let mut configuration = ProjectConfiguration::load(path).unwrap();
                    configuration.timeline.as_mut().unwrap().segments[0].name =
                        Some("Edited after Stop".into());
                    configuration.write(path).unwrap();
                }
            }
            PreparingEntryCase::EditedMetadata => {
                for path in [candidate.path(), ordinary.path()] {
                    let mut metadata = RecordingMeta::load_for_project(path).unwrap();
                    metadata.pretty_name.push_str(" edited after Stop");
                    metadata.save_for_project().unwrap();
                }
                candidate_recording = RecoveryManager::inspect_recording(candidate.path()).unwrap();
                ordinary_recording = RecoveryManager::inspect_recording(ordinary.path()).unwrap();
            }
            PreparingEntryCase::StaleAnalysis => {
                candidate_recording.meta.pretty_name.push_str(" stale");
                ordinary_recording.meta.pretty_name.push_str(" stale");
            }
            PreparingEntryCase::RequiredTrackFailure => {
                for path in [candidate.path(), ordinary.path()] {
                    fs::write(
                        path.join("recording-diagnostics.json"),
                        br#"{"version":2,"segments":[{"trackFailures":[{"track":"display","reason":"injected requested track failure"}]}]}"#,
                    )
                    .unwrap();
                }
            }
        }
        let candidate_before = recovery_snapshot(candidate.path()).unwrap();
        let ordinary_before = recovery_snapshot(ordinary.path()).unwrap();
        let transitions = job.test_transitions();
        let held_locks = matches!(case, PreparingEntryCase::HeldRecoveryLock).then(|| {
            (
                RecoveryLock::acquire(candidate.path()).unwrap(),
                RecoveryLock::acquire(ordinary.path()).unwrap(),
            )
        });
        let expected = RecoveryManager::finalize(&ordinary_recording)
            .map(|recording| serde_json::to_value(recording.meta).unwrap())
            .map_err(|error| error.to_string());
        let actual = RecoveryManager::finalize_with_preparing(&candidate_recording, job)
            .map(|recording| serde_json::to_value(recording.meta).unwrap())
            .map_err(|error| error.to_string());
        assert_eq!(actual, expected);
        assert_eq!(
            observer.publication_succeeded(),
            matches!(case, PreparingEntryCase::Supported) && actual.is_ok()
        );
        assert!(matches!(observer.latest(), PreparingStudioState::Ended));
        let expected_transitions = match case {
            PreparingEntryCase::Supported => vec![
                PreparingStudioTestTransition::Available,
                PreparingStudioTestTransition::Ended,
            ],
            PreparingEntryCase::EditedConfiguration => vec![
                PreparingStudioTestTransition::Unavailable(
                    "Persisted stopped configuration changed".into(),
                ),
                PreparingStudioTestTransition::Ended,
            ],
            PreparingEntryCase::EditedMetadata | PreparingEntryCase::WrongStoppedProject => vec![
                PreparingStudioTestTransition::Unavailable(
                    "Stopped recording identity or metadata changed".into(),
                ),
                PreparingStudioTestTransition::Ended,
            ],
            PreparingEntryCase::StaleAnalysis
            | PreparingEntryCase::RequiredTrackFailure
            | PreparingEntryCase::HeldRecoveryLock => vec![PreparingStudioTestTransition::Ended],
        };
        assert_eq!(*transitions.lock().unwrap(), expected_transitions);
        drop(held_locks);
        drop(wait_for_recovery_lock(candidate.path()));
        assert!(RecoveryLock::acquire(ordinary.path()).is_ok());
        if matches!(
            case,
            PreparingEntryCase::StaleAnalysis
                | PreparingEntryCase::RequiredTrackFailure
                | PreparingEntryCase::HeldRecoveryLock
        ) {
            assert!(actual.is_err());
            assert_eq!(
                recovery_snapshot(candidate.path()).unwrap(),
                candidate_before
            );
            assert_eq!(recovery_snapshot(ordinary.path()).unwrap(), ordinary_before);
            assert!(!candidate.path().join(OUTPUT).exists());
            assert!(!ordinary.path().join(OUTPUT).exists());
        } else {
            assert!(actual.is_ok());
            assert!(recovery_snapshots_same_content(
                &recovery_snapshot(candidate.path()).unwrap(),
                &recovery_snapshot(ordinary.path()).unwrap()
            ));
            assert_eq!(
                fs::read(candidate.path().join(OUTPUT)).unwrap(),
                fs::read(ordinary.path().join(OUTPUT)).unwrap()
            );
            assert!(probe_video_can_decode(&candidate.path().join(OUTPUT)).unwrap());
        }
    }

    #[test]
    fn inspected_preparing_finalization_matches_ordinary_outputs_and_metadata() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::Supported);
    }

    #[test]
    fn preparing_retirement_preserves_every_encoded_video_packet() {
        fn packets(path: &Path) -> Vec<Vec<u8>> {
            let mut input = ffmpeg::format::input(path).unwrap();
            let video = input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .unwrap()
                .index();
            input
                .packets()
                .filter_map(|(stream, packet)| {
                    (stream.index() == video).then(|| packet.data().unwrap().to_vec())
                })
                .collect()
        }

        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let completed = completed_preparing_fixture(project);
        let (job, observer) = PreparingStudioJob::claim(&completed, 42).unwrap();
        let metadata = RecordingMeta::load_for_project(project).unwrap();
        let recording = RecoveryManager::analyze_incomplete(project, &metadata).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let original = scratch.path().join("original.mp4");
        let mut joined = fs::File::create(&original).unwrap();
        let segment = &recording.recoverable_segments[0];
        for path in segment
            .display_init_segment
            .iter()
            .chain(&segment.display_fragments)
        {
            std::io::copy(&mut fs::File::open(path).unwrap(), &mut joined).unwrap();
        }
        drop(joined);
        let expected = packets(&original);
        assert_eq!(expected.len(), 60);
        RecoveryManager::finalize_with_preparing(&recording, job).unwrap();
        assert!(observer.publication_succeeded());
        drop(observer);
        drop(wait_for_recovery_lock(project));
        assert_eq!(packets(&project.join(OUTPUT)), expected);
        let workspaces: Vec<_> = fs::read_dir(project)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".recovery-")
            })
            .collect();
        assert_eq!(workspaces.len(), 1);
        assert!(!workspaces[0].path().join("original-segments").exists());
        assert!(matches!(
            RecordingMeta::load_for_project(project)
                .unwrap()
                .studio_meta()
                .unwrap()
                .status(),
            StudioRecordingStatus::Complete
        ));
    }

    #[test]
    fn inspected_preparing_finalization_matches_ordinary_configuration_behavior_after_edits() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::EditedConfiguration);
    }

    #[test]
    fn inspected_preparing_finalization_preserves_fresh_metadata_edits_and_declines_preview() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::EditedMetadata);
    }

    #[test]
    fn inspected_preparing_finalization_preserves_recovery_lock_contention_without_writes() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::HeldRecoveryLock);
    }

    #[test]
    fn inspected_preparing_finalization_declines_a_different_stopped_project() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::WrongStoppedProject);
    }

    #[test]
    fn inspected_preparing_finalization_rejects_stale_analysis_without_writes() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::StaleAnalysis);
    }

    #[test]
    fn inspected_preparing_finalization_preserves_requested_track_failure() {
        assert_preparing_entry_point_matches_ordinary(PreparingEntryCase::RequiredTrackFailure);
    }

    #[test]
    fn preparing_finalizer_revokes_sources_and_retains_lock_until_last_reader_closes() {
        use std::io::Read;

        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let completed = completed_preparing_fixture(project);
        let (job, observer) = PreparingStudioJob::claim(&completed, 42).unwrap();
        let metadata = RecordingMeta::load_for_project(project).unwrap();
        let recording = RecoveryManager::analyze_incomplete(project, &metadata).unwrap();
        let mut retained = None;
        RecoveryManager::finalize_with_publication(
            &recording,
            RecoveryPurpose::Finalize,
            copy_recovery_input_with_durability,
            |_, _| {
                let sources = match observer.latest() {
                    PreparingStudioState::Available(sources) => sources,
                    PreparingStudioState::Unavailable(reason) => panic!("{reason}"),
                    _ => panic!("Expected preparing sources before publication"),
                };
                let live = sources.live().unwrap();
                let video = live.video(0, PreparingVideoTrack::Display).unwrap();
                let (source, paths) = video.input().unwrap();
                let expected = fs::read(project.join("content/segments").join(&paths[0]))?;
                let mut reader = source.reader(&paths[0])?;
                let mut header = [0; 8];
                reader.read_exact(&mut header)?;
                assert_eq!(&header, &expected[..8]);
                retained = Some((sources.clone(), reader, expected));
                Ok(())
            },
            publish_recovery,
            RecoveryLock::acquire,
            Some(job),
        )
        .unwrap();
        assert!(matches!(observer.latest(), PreparingStudioState::Ended));
        let (sources, mut reader, expected) = retained.unwrap();
        assert!(sources.live().is_none());
        assert!(RecoveryLock::acquire(project).is_err());
        drop(sources);
        drop(observer);
        assert!(RecoveryLock::acquire(project).is_err());
        let mut remaining = Vec::new();
        reader.read_to_end(&mut remaining).unwrap();
        assert_eq!(remaining, expected[8..]);
        drop(reader);
        drop(wait_for_recovery_lock(project));
        let finalized = RecordingMeta::load_for_project(project).unwrap();
        assert!(matches!(
            finalized.studio_meta().unwrap().status(),
            StudioRecordingStatus::Complete
        ));
    }

    #[test]
    fn preparing_config_drift_declines_preview_without_failing_finalization() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let completed = completed_preparing_fixture(project);
        let (job, observer) = PreparingStudioJob::claim(&completed, 7).unwrap();
        let mut configuration = ProjectConfiguration::load(project).unwrap();
        configuration.timeline.as_mut().unwrap().segments[0].name = Some("Changed".into());
        configuration.write(project).unwrap();
        let metadata = RecordingMeta::load_for_project(project).unwrap();
        let recording = RecoveryManager::analyze_incomplete(project, &metadata).unwrap();
        RecoveryManager::finalize_with_publication(
            &recording,
            RecoveryPurpose::Finalize,
            copy_recovery_input_with_durability,
            |_, _| {
                assert!(matches!(
                    observer.latest(),
                    PreparingStudioState::Unavailable(_)
                ));
                Ok(())
            },
            publish_recovery,
            RecoveryLock::acquire,
            Some(job),
        )
        .unwrap();
        assert!(matches!(observer.latest(), PreparingStudioState::Ended));
        assert!(project.join(OUTPUT).is_file());
        assert!(RecoveryLock::acquire(project).is_ok());
    }

    #[test]
    fn preparing_finalizer_panic_revokes_capability_without_unlocking_live_reader() {
        use std::io::Read;

        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let completed = completed_preparing_fixture(project);
        let (job, observer) = PreparingStudioJob::claim(&completed, 8).unwrap();
        let metadata = RecordingMeta::load_for_project(project).unwrap();
        let recording = RecoveryManager::analyze_incomplete(project, &metadata).unwrap();
        let before = recovery_snapshot(project).unwrap();
        let mut retained = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            RecoveryManager::finalize_with_publication(
                &recording,
                RecoveryPurpose::Finalize,
                copy_recovery_input_with_durability,
                |_, _| {
                    let sources = match observer.latest() {
                        PreparingStudioState::Available(sources) => sources,
                        PreparingStudioState::Unavailable(reason) => panic!("{reason}"),
                        _ => panic!("Expected preparing sources before injected failure"),
                    };
                    let live = sources.live().unwrap();
                    let video = live.video(0, PreparingVideoTrack::Display).unwrap();
                    let (source, paths) = video.input().unwrap();
                    let mut reader = source.reader(&paths[0])?;
                    let mut header = [0; 8];
                    reader.read_exact(&mut header)?;
                    retained = Some((sources.clone(), reader));
                    panic!("Injected finalizer interruption after source publication");
                },
                publish_recovery,
                RecoveryLock::acquire,
                Some(job),
            )
        }));
        assert!(result.is_err());
        assert!(matches!(observer.latest(), PreparingStudioState::Ended));
        let (sources, reader) = retained.unwrap();
        assert!(sources.live().is_none());
        drop(sources);
        assert!(RecoveryLock::acquire(project).is_err());
        drop(reader);
        assert!(RecoveryLock::acquire(project).is_ok());
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        assert!(project.join(DISPLAY).is_dir());
        assert!(!project.join(OUTPUT).exists());
    }

    #[test]
    fn preparing_drifted_completion_uses_ordinary_success_path() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let mut completed = completed_preparing_fixture(project);
        let (job, observer) = PreparingStudioJob::claim(&completed, 9).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = &mut completed.meta else {
            panic!()
        };
        inner.segments[0].display.fps = 60;
        assert!(RecoveryManager::remux_stopped_with_preparing(&completed, job).unwrap());
        assert!(matches!(observer.latest(), PreparingStudioState::Ended));
        assert!(project.join(OUTPUT).is_file());
        assert!(RecoveryLock::acquire(project).is_ok());
    }

    #[test]
    fn a_stop_without_a_preparing_editor_retires_the_original_media_backup() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();

        assert!(RecoveryManager::remux_if_needed(project).unwrap());

        let workspaces: Vec<_> = fs::read_dir(project)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".recovery-")
            })
            .collect();
        assert_eq!(workspaces.len(), 1);
        assert!(!workspaces[0].join("original-segments").exists());
        let meta = RecordingMeta::load_for_project(project).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
            panic!()
        };
        let display = meta.path(&inner.segments[0].display.path);
        assert!(cap_enc_ffmpeg::remux::get_video_fps(&display).is_some());
    }

    #[test]
    fn a_stop_whose_preparing_editor_declines_retires_the_original_media_backup() {
        use super::preparing_observer::PreparingStudioTestTransition;
        use crate::studio_recording::CleanStoppedStudio;

        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let mut completed = completed_preparing_fixture(project);
        let mut configuration = ProjectConfiguration::load(project).unwrap();
        configuration.markers = vec![cap_project::TimelineMarker::new(0, 0.5)];
        configuration.write(project).unwrap();
        completed.clean_stopped = CleanStoppedStudio::for_test(
            RecordingMeta::load_for_project(project).unwrap(),
            configuration,
        );
        let (job, observer) = PreparingStudioJob::claim(&completed, 11).unwrap();
        let transitions = job.test_transitions();

        assert!(RecoveryManager::remux_stopped_with_preparing(&completed, job).unwrap());

        assert_eq!(
            *transitions.lock().unwrap(),
            vec![
                PreparingStudioTestTransition::Unavailable(
                    "Edited or legacy configuration requires ordinary loading".into(),
                ),
                PreparingStudioTestTransition::Ended,
            ]
        );
        assert!(!observer.publication_succeeded());
        let workspaces: Vec<_> = fs::read_dir(project)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".recovery-")
            })
            .collect();
        assert_eq!(workspaces.len(), 1);
        assert!(!workspaces[0].join("original-segments").exists());
        assert!(probe_video_can_decode(&project.join(OUTPUT)).unwrap());
        assert!(RecoveryLock::acquire(project).is_ok());
    }

    #[test]
    fn studio_finalization_keeps_the_recorded_display_fps() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let mut meta = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut meta.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.segments[0].display.fps = 120;
        meta.save_for_project().unwrap();

        assert!(RecoveryManager::remux_if_needed(project).unwrap());
        let meta = RecordingMeta::load_for_project(project).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
            panic!()
        };
        let display = meta.path(&inner.segments[0].display.path);
        assert_ne!(cap_enc_ffmpeg::remux::get_video_fps(&display), Some(120));
        assert_eq!(inner.segments[0].display.fps, 120);
    }

    #[test]
    fn studio_finalization_without_a_recorded_fps_uses_the_base_rate_not_the_average() {
        // A 60 fps capture of a mostly static screen: short bursts on the
        // 60 fps grid between long holds, averaging well under 60 fps.
        let times = (0..4u64)
            .flat_map(|burst| (0..6u64).map(move |k| burst * 500_000 + k * 1_000_000 / 60));
        let directory = studio_project_with_frames(StudioRecordingStatus::NeedsRemux, 60, times);
        let project = directory.path();
        let mut meta = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut meta.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.segments[0].display.fps = 0;
        meta.save_for_project().unwrap();

        assert!(RecoveryManager::remux_if_needed(project).unwrap());
        let meta = RecordingMeta::load_for_project(project).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
            panic!()
        };
        let display = meta.path(&inner.segments[0].display.path);
        let average = cap_enc_ffmpeg::remux::get_video_fps(&display).unwrap();
        assert!(average < 30, "fixture averages {average} fps");
        assert_eq!(inner.segments[0].display.fps, 60);
    }

    #[test]
    fn studio_finalization_preserves_encoded_audio_samples_and_offsets() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let microphone = add_fragmented_audio(project, "audio-input", 90);
        let system_audio = add_fragmented_audio(project, "system_audio", 90);
        let original_audio = cap_audio::AudioData::from_file(&microphone).unwrap();
        let mut meta = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut meta.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.segments[0].mic = Some(AudioMeta {
            path: "content/segments/segment-0/audio-input.m4a".into(),
            start_time: Some(-0.125),
            device_id: Some("benchmark microphone".into()),
            gap_summary: None,
            digital_silence_ms: Some(190_000),
        });
        inner.segments[0].system_audio = Some(AudioMeta {
            path: "content/segments/segment-0/system_audio.m4a".into(),
            start_time: Some(0.25),
            device_id: None,
            gap_summary: None,
            digital_silence_ms: None,
        });
        meta.save_for_project().unwrap();

        assert!(RecoveryManager::remux_if_needed(project).unwrap());
        let meta = RecordingMeta::load_for_project(project).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
            panic!()
        };
        let segment = &inner.segments[0];
        let mic = segment.mic.as_ref().unwrap();
        assert_eq!(
            mic.path.as_str(),
            "content/segments/segment-0/audio-input.m4a"
        );
        assert_eq!(mic.start_time, Some(-0.125));
        assert_eq!(mic.device_id.as_deref(), Some("benchmark microphone"));
        assert_eq!(mic.digital_silence_ms, Some(190_000));
        assert_eq!(
            segment.system_audio.as_ref().unwrap().start_time,
            Some(0.25)
        );
        for path in [&microphone, &system_audio] {
            let audio = cap_audio::AudioData::from_file(path).unwrap();
            assert_eq!(audio.channels(), original_audio.channels());
            assert_eq!(audio.samples(), original_audio.samples());
        }
        let backup = fs::read_dir(project)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".recovery-")
            })
            .unwrap();
        // A stop without a preparing editor retires the original backup once
        // the published tracks above are in place.
        assert!(!backup.join("original-segments").exists());
    }

    #[test]
    fn studio_finalization_preserves_a_live_managed_audio_decoder() {
        use cap_audio::{AudioStream, ChunkRead};
        use std::sync::{Arc, atomic::AtomicBool};

        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let microphone = add_fragmented_audio(project, "audio-input", 2880);
        assert!(microphone.metadata().unwrap().len() > 4 * 64 * 1024);
        let original_audio = cap_audio::AudioData::from_file(&microphone).unwrap();
        let mut meta = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut meta.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.segments[0].mic = Some(AudioMeta {
            path: "content/segments/segment-0/audio-input.m4a".into(),
            start_time: Some(-0.125),
            device_id: None,
            gap_summary: None,
            digital_silence_ms: None,
        });
        meta.save_for_project().unwrap();
        let recording = RecoveryManager::analyze_incomplete(project, &meta).unwrap();
        let source = RelocatableSource::new(project.join("content/segments")).unwrap();
        let mut audio = AudioStream::open_relocatable(
            &source,
            [Path::new("segment-0/audio-input.m4a")],
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let ChunkRead::Chunk(prefix) = audio.read_chunk(4096).unwrap() else {
            panic!()
        };
        assert_eq!(prefix.source_start_sample, 0);
        let mut decoded = prefix.samples;
        let recovered =
            RecoveryManager::finalize_with_relocatable_source(&recording, &source).unwrap();
        assert_eq!(recovered.project_path, project);
        loop {
            match audio.read_chunk(4096).unwrap() {
                ChunkRead::Chunk(chunk) => {
                    assert_eq!(
                        chunk.source_start_sample as usize,
                        decoded.len() / usize::from(original_audio.channels())
                    );
                    assert_eq!(chunk.channels, original_audio.channels());
                    decoded.extend(chunk.samples);
                }
                ChunkRead::Eof { next_sample } => {
                    assert_eq!(
                        next_sample as usize,
                        decoded.len() / usize::from(original_audio.channels())
                    );
                    break;
                }
            }
        }
        let expected = original_audio
            .samples()
            .iter()
            .map(|sample| sample.to_bits());
        assert!(decoded.iter().map(|sample| sample.to_bits()).eq(expected));
        let finalized = cap_audio::AudioData::from_file(&microphone).unwrap();
        assert!(
            finalized
                .samples()
                .iter()
                .map(|sample| sample.to_bits())
                .eq(original_audio
                    .samples()
                    .iter()
                    .map(|sample| sample.to_bits()))
        );
        let persisted = RecordingMeta::load_for_project(project).unwrap();
        assert_eq!(
            serde_json::to_value(persisted.studio_meta()).unwrap(),
            serde_json::to_value(&recovered.meta).unwrap()
        );
    }

    #[test]
    fn recovery_copies_have_independent_bytes_and_preserve_existing_destinations() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::write(&source, b"original recording").unwrap();
        copy_recovery_input(&source, &destination).unwrap();
        fs::write(&destination, b"staged recording").unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"original recording");
        assert!(copy_recovery_input(&source, &destination).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"staged recording");
    }

    fn change_fragment_bytes(project: &Path) {
        let path = project.join(FRAGMENT);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut bytes = fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, bytes).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
    }

    fn assert_unpublished(project: &Path) {
        assert!(project.join(DISPLAY).is_dir());
        assert!(!project.join(OUTPUT).exists());
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
        assert!(fs::read_dir(project).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".recovery-")
        }));
    }

    fn assert_staged_output(staged: &Path) {
        validate_recovered_track(&staged.join(OUTPUT), ffmpeg::media::Type::Video).unwrap();
        assert!(matches!(
            RecordingMeta::load_for_project(staged)
                .unwrap()
                .studio_meta()
                .unwrap()
                .status(),
            StudioRecordingStatus::Complete
        ));
    }

    #[derive(Clone, Copy)]
    enum SourceChange {
        FragmentBytes,
        AddedSegment,
        RemovedFragment,
    }

    impl SourceChange {
        fn apply(self, project: &Path) {
            match self {
                Self::FragmentBytes => change_fragment_bytes(project),
                Self::AddedSegment => {
                    fs::create_dir(project.join("content/segments/segment-1")).unwrap();
                }
                Self::RemovedFragment => fs::remove_file(project.join(FRAGMENT)).unwrap(),
            }
        }
    }

    fn check_persistent_source_changes(during_copy: bool) {
        for change in [
            SourceChange::FragmentBytes,
            SourceChange::AddedSegment,
            SourceChange::RemovedFragment,
        ] {
            let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
            let project = directory.path();
            let recording = RecoveryManager::inspect_recording(project).unwrap();
            let expected = RefCell::new(None);
            let reached_final_check = Cell::new(false);
            let error = RecoveryManager::finalize_with_operations(
                &recording,
                RecoveryPurpose::Finalize,
                |source, destination, durability| {
                    copy_recovery_input_with_durability(source, destination, durability)?;
                    if during_copy && source == project.join("content") {
                        change.apply(project);
                        *expected.borrow_mut() = Some(recovery_snapshot(project)?);
                    }
                    Ok(())
                },
                |source, staged| {
                    assert_staged_output(staged);
                    reached_final_check.set(true);
                    if !during_copy {
                        change.apply(source);
                        *expected.borrow_mut() = Some(recovery_snapshot(source)?);
                    }
                    Ok(())
                },
            )
            .unwrap_err();
            assert!(matches!(error, RecoveryError::Validation(message)
                if message == "Recording changed before publication"));
            assert!(reached_final_check.get());
            assert_eq!(
                recovery_snapshot(project).unwrap(),
                expected.into_inner().unwrap()
            );
            assert_unpublished(project);
        }
    }

    #[test]
    fn persistent_source_changes_during_copy_cannot_publish() {
        check_persistent_source_changes(true);
    }

    #[test]
    fn persistent_source_changes_before_publication_cannot_publish() {
        check_persistent_source_changes(false);
    }

    #[test]
    fn failed_copy_preserves_originals_and_removes_partial_stage() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        let before = recovery_snapshot(project).unwrap();
        let error = RecoveryManager::finalize_with_operations(
            &recording,
            RecoveryPurpose::Finalize,
            |source, destination, _| {
                assert_eq!(source, project.join("content"));
                fs::create_dir(destination)?;
                fs::write(destination.join("partial.m4s"), b"partial copy")?;
                Err(io::Error::other("injected copy failure").into())
            },
            |_, _| panic!("failed copy must not reach the final source check"),
        )
        .unwrap_err();
        assert!(matches!(error, RecoveryError::Io(error)
            if error.to_string() == "injected copy failure"));
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        assert_unpublished(project);
    }

    #[test]
    fn independently_changed_staged_bytes_cannot_publish() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        let before = recovery_snapshot(project).unwrap();
        let error = RecoveryManager::finalize_with_operations(
            &recording,
            RecoveryPurpose::Finalize,
            |source, destination, durability| {
                copy_recovery_input_with_durability(source, destination, durability)?;
                if source == project.join("content") {
                    change_fragment_bytes(destination.parent().unwrap());
                }
                Ok(())
            },
            |_, _| panic!("changed staged bytes must not reach the final source check"),
        )
        .unwrap_err();
        assert!(matches!(error, RecoveryError::Validation(message)
            if message == "Recording changed while copying"));
        assert_eq!(recovery_snapshot(project).unwrap(), before);
        assert_unpublished(project);
    }

    #[test]
    fn late_required_track_failure_preserves_originals_without_publication() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        let expected = RefCell::new(None);
        let error = RecoveryManager::finalize_with_operations(
            &recording,
            RecoveryPurpose::Finalize,
            copy_recovery_input_with_durability,
            |source, staged| {
                assert_staged_output(staged);
                fs::write(
                    source.join("recording-diagnostics.json"),
                    br#"{"version":2,"segments":[{"trackFailures":[{"track":"display","stage":"stop","error":"injected late failure"}]}]}"#,
                )?;
                *expected.borrow_mut() = Some(recovery_snapshot(source)?);
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(error, RecoveryError::RequiredTrackFailure(_)));
        assert_eq!(
            recovery_snapshot(project).unwrap(),
            expected.into_inner().unwrap()
        );
        assert_unpublished(project);
    }

    #[test]
    fn clean_finalization_accepts_source_restored_identically_before_publication() {
        let directory = playable_studio_project(StudioRecordingStatus::NeedsRemux);
        let project = directory.path();
        let recording = RecoveryManager::inspect_recording(project).unwrap();
        let before = recovery_snapshot(project).unwrap();
        let raw = fs::read(project.join(FRAGMENT)).unwrap();
        let reached_final_check = Cell::new(false);
        RecoveryManager::finalize_with_operations(
            &recording,
            RecoveryPurpose::Finalize,
            |source, destination, durability| {
                copy_recovery_input_with_durability(source, destination, durability)?;
                if source == project.join("content") {
                    change_fragment_bytes(project);
                }
                Ok(())
            },
            |source, staged| {
                assert_staged_output(staged);
                assert_ne!(recovery_snapshot(source)?, before);
                let fragment = source.join(FRAGMENT);
                let modified = fs::metadata(&fragment)?.modified()?;
                fs::write(&fragment, &raw)?;
                fs::OpenOptions::new()
                    .write(true)
                    .open(&fragment)?
                    .set_times(fs::FileTimes::new().set_modified(modified))?;
                assert_eq!(recovery_snapshot(source)?, before);
                reached_final_check.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(reached_final_check.get());
        assert_staged_output(project);
        let workspace = fs::read_dir(project)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("original-segments").is_dir())
            .unwrap();
        for (path, entry) in before {
            let backup = if let Ok(relative) = path.strip_prefix("content/segments") {
                workspace.join("original-segments").join(relative)
            } else {
                continue;
            };
            match entry {
                Some(RecoverySnapshotEntry::ContentHash(digest)) => {
                    assert_eq!(blake3::hash(&fs::read(backup).unwrap()).as_bytes(), &digest);
                }
                Some(RecoverySnapshotEntry::Media(stamp)) => {
                    assert_eq!(
                        recovery_media_stamp(&backup, &fs::metadata(&backup).unwrap()).unwrap(),
                        stamp
                    );
                }
                None => assert!(backup.is_dir()),
            }
        }
    }

    #[test]
    fn full_validation_keeps_early_source_change_rejection() {
        for (purpose, status) in [
            (RecoveryPurpose::Recover, StudioRecordingStatus::NeedsRemux),
            (RecoveryPurpose::Finalize, StudioRecordingStatus::InProgress),
        ] {
            let directory = playable_studio_project(status);
            let project = directory.path();
            let recording = RecoveryManager::inspect_recording(project).unwrap();
            let expected = RefCell::new(None);
            let error = RecoveryManager::finalize_with_operations(
                &recording,
                purpose,
                |source, destination, durability| {
                    copy_recovery_input_with_durability(source, destination, durability)?;
                    if source == project.join("content") {
                        change_fragment_bytes(project);
                        *expected.borrow_mut() = Some(recovery_snapshot(project)?);
                    }
                    Ok(())
                },
                |_, _| panic!("full validation must reject before source restoration is possible"),
            )
            .unwrap_err();
            assert!(matches!(error, RecoveryError::Validation(message)
                if message == "Recording changed while copying"));
            assert_eq!(
                recovery_snapshot(project).unwrap(),
                expected.into_inner().unwrap()
            );
            assert_unpublished(project);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEEP_AUDIT_MEDIA_BYTES, RecoveryManager, RecoveryPurpose, StudioRecordingStatus,
        VideoValidation, deep_audit_replaces_full_validation, replace_file,
        start_time_or_display_fallback, valid_recovered_audio, validate_recovered_audio_in_order,
        validate_recovery_track,
    };
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn only_clean_finalization_uses_bounded_video_validation() {
        for status in [
            None,
            Some(StudioRecordingStatus::InProgress),
            Some(StudioRecordingStatus::NeedsRemux),
            Some(StudioRecordingStatus::Complete),
            Some(StudioRecordingStatus::Failed {
                error: "capture failed".into(),
            }),
        ] {
            assert_eq!(
                RecoveryPurpose::Recover.video_validation(status.clone()),
                VideoValidation::Full
            );
            let expected = if matches!(status, Some(StudioRecordingStatus::NeedsRemux)) {
                VideoValidation::Bounded
            } else {
                VideoValidation::Full
            };
            assert_eq!(RecoveryPurpose::Finalize.video_validation(status), expected);
        }
    }

    #[test]
    fn interrupted_recovery_keeps_full_video_validation_for_large_media() {
        let large = DEEP_AUDIT_MEDIA_BYTES + 1;
        assert!(!deep_audit_replaces_full_validation(
            RecoveryPurpose::Recover,
            Some(StudioRecordingStatus::InProgress),
            VideoValidation::Full,
            large,
        ));
        assert!(!deep_audit_replaces_full_validation(
            RecoveryPurpose::Finalize,
            Some(StudioRecordingStatus::InProgress),
            VideoValidation::Full,
            large,
        ));
        assert!(deep_audit_replaces_full_validation(
            RecoveryPurpose::Finalize,
            Some(StudioRecordingStatus::Complete),
            VideoValidation::Full,
            large,
        ));
        assert!(!deep_audit_replaces_full_validation(
            RecoveryPurpose::Finalize,
            Some(StudioRecordingStatus::Complete),
            VideoValidation::Bounded,
            large,
        ));
    }

    #[test]
    fn bounded_video_validation_rejects_empty_and_unplayable_media() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("display.mp4");
        for bytes in [b"".as_slice(), b"invalid video".as_slice()] {
            fs::write(&path, bytes).unwrap();
            assert!(
                validate_recovery_track(
                    &path,
                    ffmpeg::media::Type::Video,
                    VideoValidation::Bounded
                )
                .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn completed_instant_audio_requirement_preserves_inputs_when_audio_is_missing() {
        let directory = tempdir().unwrap();
        let project = directory.path();
        let display = project.join("content/display");
        fs::create_dir_all(&display).unwrap();
        fs::write(display.join("init.mp4"), b"original video init").unwrap();
        let output = project.join("content/output.mp4");
        fs::write(&output, b"original output").unwrap();
        let before = super::recovery_snapshot(project).unwrap();

        let error = RecoveryManager::finalize_instant_output_with_completion(
            &display,
            &project.join("content/audio"),
            &output,
            Some((project.to_path_buf(), true)),
        )
        .unwrap_err();

        assert!(error.to_string().contains("Missing required Instant audio"));
        assert_eq!(super::recovery_snapshot(project).unwrap(), before);
        assert!(fs::read_dir(project).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".recovery-")
        }));
    }

    #[test]
    fn completed_instant_rejects_other_paths_in_the_same_project_without_mutation() {
        let directory = tempdir().unwrap();
        let project = directory.path();
        let content = project.join("content");
        fs::create_dir(&content).unwrap();
        fs::write(content.join("original.mp4"), b"original output").unwrap();
        let before = super::recovery_snapshot(project).unwrap();

        for (display, audio, output) in [
            ("other", "audio", "output.mp4"),
            ("display", "other", "output.mp4"),
            ("display", "audio", "original.mp4"),
        ] {
            let error = RecoveryManager::finalize_instant_output_with_completion(
                &content.join(display),
                &content.join(audio),
                &content.join(output),
                Some((project.to_path_buf(), false)),
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("must use the recorded track and output paths")
            );
            assert_eq!(super::recovery_snapshot(project).unwrap(), before);
            assert_eq!(fs::read_dir(project).unwrap().count(), 1);
        }
    }

    fn complete_m4s_fragment() -> Vec<u8> {
        let mut fragment = Vec::new();
        for name in [b"moof", b"mdat"] {
            fragment.extend_from_slice(&72u32.to_be_bytes());
            fragment.extend_from_slice(name);
            fragment.extend_from_slice(&[0; 64]);
        }
        fragment
    }

    #[test]
    fn recovery_keeps_a_completed_fragment_listed_pending_after_an_earlier_valid_fragment() {
        let dir = tempdir().unwrap();
        let fragment = complete_m4s_fragment();
        fs::write(dir.path().join("init.mp4"), [0; 128]).unwrap();
        for name in ["segment_001.m4s", "segment_002.m4s"] {
            fs::write(dir.path().join(name), &fragment).unwrap();
        }
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": 5,
            "type": "m4s_segments",
            "init_segment": "init.mp4",
            "segments": [
                {"path": "segment_001.m4s", "is_complete": true, "file_size": fragment.len()},
                {"path": "segment_002.m4s", "is_complete": false, "file_size": null}
            ]
        }))
        .unwrap();
        fs::write(dir.path().join("manifest.json"), manifest).unwrap();
        let recovered = RecoveryManager::find_complete_fragments_with_init(dir.path());
        assert_eq!(
            recovered.fragments,
            ["segment_001.m4s", "segment_002.m4s"].map(|name| dir.path().join(name))
        );
    }

    #[test]
    fn recovery_still_rejects_pending_and_mismatched_fragments_that_are_not_complete() {
        let dir = tempdir().unwrap();
        let fragment = complete_m4s_fragment();
        fs::write(dir.path().join("init.mp4"), [0; 128]).unwrap();
        fs::write(dir.path().join("segment_001.m4s"), &fragment).unwrap();
        fs::write(dir.path().join("segment_002.m4s"), &fragment).unwrap();
        fs::write(
            dir.path().join("segment_003.m4s"),
            &fragment[..fragment.len() - 1],
        )
        .unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": 5,
            "type": "m4s_segments",
            "init_segment": "init.mp4",
            "segments": [
                {"path": "segment_001.m4s", "is_complete": true, "file_size": fragment.len()},
                {"path": "segment_002.m4s", "is_complete": true, "file_size": fragment.len() + 1},
                {"path": "segment_003.m4s", "is_complete": false, "file_size": null}
            ]
        }))
        .unwrap();
        fs::write(dir.path().join("manifest.json"), manifest).unwrap();
        let recovered = RecoveryManager::find_complete_fragments_with_init(dir.path());
        assert_eq!(recovered.fragments, [dir.path().join("segment_001.m4s")]);
    }

    #[test]
    fn recovery_includes_complete_fragments_missing_from_the_last_manifest() {
        let dir = tempdir().unwrap();
        let fragment = complete_m4s_fragment();
        fs::write(dir.path().join("init.mp4"), [0; 128]).unwrap();
        for name in [
            "segment_001.m4s",
            "segment_002.m4s",
            "segment_999.m4s",
            "segment_1000.m4s",
        ] {
            fs::write(dir.path().join(name), &fragment).unwrap();
        }
        fs::write(
            dir.path().join("segment_1001.m4s"),
            &fragment[..fragment.len() - 1],
        )
        .unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": 5,
            "type": "m4s_segments",
            "init_segment": "init.mp4",
            "segments": [
                {"path": "segment_001.m4s", "is_complete": true, "file_size": fragment.len()},
                {"path": "segment_002.m4s", "is_complete": true, "file_size": fragment.len() + 1}
            ]
        }))
        .unwrap();
        fs::write(dir.path().join("manifest.json"), &manifest).unwrap();

        let recovered = RecoveryManager::find_complete_fragments_with_init(dir.path());
        assert_eq!(
            recovered.fragments,
            ["segment_001.m4s", "segment_999.m4s", "segment_1000.m4s"]
                .map(|name| dir.path().join(name))
        );
        assert_eq!(
            fs::read(dir.path().join("manifest.json")).unwrap(),
            manifest
        );
        assert!(dir.path().join("segment_1001.m4s").is_file());
    }

    #[test]
    fn recovery_reconstructs_only_complete_fragments_when_manifest_has_no_valid_entries() {
        let dir = tempdir().unwrap();
        let fragment = complete_m4s_fragment();
        let partial = &fragment[..fragment.len() - 1];
        fs::write(dir.path().join("init.mp4"), [0; 128]).unwrap();
        fs::write(dir.path().join("segment_001.m4s"), &fragment).unwrap();
        fs::write(dir.path().join("segment_999.m4s"), &fragment).unwrap();
        fs::write(dir.path().join("segment_1000.m4s"), &fragment).unwrap();
        fs::write(dir.path().join("segment_002.m4s"), partial).unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": 5,
            "type": "m4s_segments",
            "init_segment": "init.mp4",
            "segments": [
                {"path": "segment_001.m4s", "is_complete": false, "file_size": fragment.len()},
                {"path": "segment_999.m4s", "is_complete": false, "file_size": fragment.len()},
                {"path": "segment_1000.m4s", "is_complete": false, "file_size": fragment.len()},
                {"path": "segment_002.m4s", "is_complete": false, "file_size": partial.len()}
            ]
        }))
        .unwrap();
        fs::write(dir.path().join("manifest.json"), &manifest).unwrap();

        let recovered = RecoveryManager::find_complete_fragments_with_init(dir.path());

        assert_eq!(
            recovered.fragments,
            ["segment_001.m4s", "segment_999.m4s", "segment_1000.m4s"]
                .map(|name| dir.path().join(name))
        );
        assert_eq!(recovered.init_segment, Some(dir.path().join("init.mp4")));
        assert_eq!(
            fs::read(dir.path().join("manifest.json")).unwrap(),
            manifest
        );
        assert!(dir.path().join("segment_002.m4s").is_file());
    }

    #[test]
    fn recovery_rejects_partial_only_fragments_when_manifest_has_no_valid_entries() {
        let dir = tempdir().unwrap();
        let fragment = complete_m4s_fragment();
        let partial = &fragment[..fragment.len() - 1];
        fs::write(dir.path().join("init.mp4"), [0; 128]).unwrap();
        fs::write(dir.path().join("segment_001.m4s"), partial).unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": 5,
            "type": "m4s_segments",
            "init_segment": "init.mp4",
            "segments": [
                {"path": "segment_001.m4s", "is_complete": false, "file_size": partial.len()}
            ]
        }))
        .unwrap();
        fs::write(dir.path().join("manifest.json"), &manifest).unwrap();

        let recovered = RecoveryManager::find_complete_fragments_with_init(dir.path());

        assert!(recovered.fragments.is_empty());
        assert_eq!(
            fs::read(dir.path().join("manifest.json")).unwrap(),
            manifest
        );
        assert!(dir.path().join("segment_001.m4s").is_file());
    }

    #[test]
    fn recovery_finds_complete_fragments_without_a_readable_manifest() {
        for manifest in [None, Some("{interrupted")] {
            let dir = tempdir().unwrap();
            let fragment = complete_m4s_fragment();
            fs::write(dir.path().join("init.mp4"), [0; 128]).unwrap();
            fs::write(dir.path().join("segment_001.m4s"), &fragment).unwrap();
            fs::write(
                dir.path().join("segment_002.m4s"),
                &fragment[..fragment.len() - 1],
            )
            .unwrap();
            if let Some(manifest) = manifest {
                fs::write(dir.path().join("manifest.json"), manifest).unwrap();
            }

            let recovered = RecoveryManager::find_complete_fragments_with_init(dir.path());

            assert_eq!(recovered.fragments, [dir.path().join("segment_001.m4s")]);
            assert_eq!(recovered.init_segment, Some(dir.path().join("init.mp4")));
            assert_eq!(
                fs::read_to_string(dir.path().join("manifest.json")).ok(),
                manifest.map(str::to_string)
            );
            assert!(dir.path().join("segment_002.m4s").is_file());
        }
    }

    #[test]
    fn replace_file_overwrites_existing_destination() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("source.tmp");
        let dst = dir.path().join("destination.mp4");

        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();

        replace_file(&src, &dst).unwrap();

        assert_eq!(fs::read(&dst).unwrap(), b"new");
        assert!(!src.exists());
    }

    #[test]
    fn recovered_audio_keeps_valid_media_smaller_than_legacy_threshold() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("quiet.wav");
        let samples = [0u8; 32];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8000u32.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&samples);
        fs::write(&path, &bytes).unwrap();

        assert!(bytes.len() < 500);
        assert!(valid_recovered_audio(&path));
    }

    #[test]
    fn parallel_audio_validation_reports_the_first_failure_in_track_order() {
        let dir = tempdir().unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&68u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8000u32.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&32u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 32]);
        let tracks = ["valid-0", "missing-1", "valid-2", "missing-3", "missing-4"]
            .map(|name| dir.path().join(format!("{name}.wav")));
        for path in tracks
            .iter()
            .filter(|path| path.to_string_lossy().contains("valid-"))
        {
            fs::write(path, &bytes).unwrap();
        }
        let tracks = tracks.iter().collect::<Vec<_>>();

        for _ in 0..16 {
            let error = validate_recovered_audio_in_order(&tracks)
                .unwrap_err()
                .to_string();
            assert!(error.contains("missing-1.wav"), "{error}");
        }
        assert!(validate_recovered_audio_in_order(&[tracks[0], tracks[2]]).is_ok());
        assert!(validate_recovered_audio_in_order(&[]).is_ok());
    }

    #[test]
    fn recovered_audio_rejects_large_corrupt_media() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("corrupt.ogg");
        fs::write(&path, [0u8; 1024]).unwrap();

        assert!(!valid_recovered_audio(&path));
    }

    #[test]
    fn start_time_fallback_prefers_original_value() {
        let original = Some(0.8);
        let display = Some(0.4);
        assert_eq!(start_time_or_display_fallback(original, display), Some(0.8),);
    }

    #[test]
    fn start_time_fallback_returns_display_value_when_original_missing() {
        let display = Some(0.4374473);
        assert_eq!(
            start_time_or_display_fallback(None, display),
            Some(0.4374473),
            "mic/system audio start_time must align with display when unknown \
             so the editor's offset calculation (latest - start_time) stays at 0",
        );
    }

    #[test]
    fn start_time_fallback_returns_none_when_display_missing() {
        assert_eq!(start_time_or_display_fallback(None, None), None);
    }
}

#[cfg(test)]
mod empty_orphan_segment_tests {
    use super::*;
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};

    /// Encode a short fragmented video track so the segment passes the same
    /// media probes a real recording does.
    pub(super) fn write_fragmented_track(segment_path: &Path, track: &str) {
        ffmpeg::init().unwrap();
        std::fs::create_dir_all(segment_path).unwrap();

        let mut encoder = SegmentedVideoEncoder::init(
            segment_path.join(track),
            cap_media_info::VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 320,
                height: 240,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(30, 1),
            },
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(1),
                ..Default::default()
            },
        )
        .unwrap();

        for index in 0..60 {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 320, 240);
            frame.data_mut(0).fill(32 + index as u8);
            frame.data_mut(1).fill(128);
            encoder
                .queue_frame(frame, Duration::from_micros(index * 1_000_000 / 30))
                .unwrap();
        }

        encoder.finish().unwrap();
        assert!(!encoder.completed_segments().is_empty());
    }

    pub(super) fn write_recording_meta(project: &Path, segment_count: usize) {
        let segments = (0..segment_count)
            .map(|index| MultipleSegment {
                display: VideoMeta {
                    path: RelativePathBuf::from(format!(
                        "content/segments/segment-{index}/display.mp4"
                    )),
                    fps: 30,
                    start_time: None,
                    device_id: None,
                },
                camera: None,
                mic: None,
                system_audio: None,
                cursor: None,
                keyboard: None,
                display_notch: None,
                audio_only: false,
                cursor_shape_version: None,
            })
            .collect();

        let meta = RecordingMeta {
            platform: None,
            project_path: project.to_path_buf(),
            pretty_name: "Test Recording".to_string(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments,
                    cursors: Cursors::default(),
                    status: Some(StudioRecordingStatus::NeedsRemux),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
        };

        std::fs::write(
            project.join("recording-meta.json"),
            serde_json::to_string_pretty(&meta).unwrap(),
        )
        .unwrap();
    }

    /// A resume that fails after `create_next` has allocated the segment
    /// directory but before it has written any frames leaves that directory
    /// behind, empty. Recovery has to ignore it, otherwise the segment that
    /// does hold footage is thrown away with it.
    #[test]
    fn empty_orphan_segment_directory_does_not_block_recovery() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();

        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        std::fs::create_dir_all(project.join("content/segments/segment-1")).unwrap();
        write_recording_meta(project, 1);

        let incomplete = RecoveryManager::inspect_recording(project)
            .expect("a recording with one recoverable segment must be detected");
        assert_eq!(
            incomplete.recoverable_segments.len(),
            1,
            "the empty segment directory must not be collected"
        );

        RecoveryManager::require_recoverable_tracks(&incomplete)
            .expect("an empty orphan segment directory must not make the recording unrecoverable");
    }

    /// The guard the fix must not disarm: a segment directory that still holds
    /// footage but never made it into the recoverable set is a real
    /// inconsistency, and recovering around it would silently drop that
    /// footage from the recording.
    ///
    /// The metadata deliberately declares a single segment so that validation
    /// reaches the directory-level guard. Declaring two would fail earlier with
    /// "Missing display segment 1" and never exercise the check under test.
    #[test]
    fn segment_directory_with_footage_outside_the_recoverable_set_is_still_fatal() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();

        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        write_fragmented_track(&project.join("content/segments/segment-1"), "display");
        write_recording_meta(project, 1);

        let mut incomplete = RecoveryManager::inspect_recording(project)
            .expect("both populated segments must be detected");
        assert_eq!(incomplete.recoverable_segments.len(), 2);

        incomplete
            .recoverable_segments
            .retain(|segment| segment.index == 0);

        let error = RecoveryManager::require_recoverable_tracks(&incomplete).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("Unrecoverable display segment 1"),
            "a populated but uncollected segment must still fail validation, got: {error}"
        );
    }

    /// A directory holding only a track other than the display is not an empty
    /// orphan. Skipping it would let recovery publish a recording that silently
    /// omits that footage, so it stays fatal.
    #[test]
    fn segment_directory_holding_only_non_display_media_is_still_fatal() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();

        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        write_fragmented_track(&project.join("content/segments/segment-1"), "camera");
        write_recording_meta(project, 1);

        let incomplete =
            RecoveryManager::inspect_recording(project).expect("the display segment must be found");
        assert_eq!(
            incomplete.recoverable_segments.len(),
            1,
            "a camera-only segment has no display fragments to collect"
        );

        let error = RecoveryManager::require_recoverable_tracks(&incomplete).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("Unrecoverable display segment 1"),
            "a segment holding camera media must still fail validation, got: {error}"
        );
    }
}

#[cfg(test)]
mod sound_without_picture_tests {
    use super::empty_orphan_segment_tests::{write_fragmented_track, write_recording_meta};
    use super::*;
    use cap_enc_ffmpeg::{fragmented_audio::FragmentedAudioFile, ogg::OggFile, opus::OpusEncoder};
    use cap_media_info::AudioInfo;
    use ffmpeg::{ChannelLayout, format::Sample, format::sample::Type};
    use std::collections::BTreeMap;

    const KILLED_WRITER: &str = "CAP_RECOVERY_KILLED_WRITER";
    const KILLED_WRITER_READY: &str = "cap-recovery-killed-writer-ready";
    const KILLED_WRITER_TEST: &str = "a_killed_camera_take_recovers_its_sound_over_a_stand_in";
    const SOUND_SECS: usize = 8;
    const TOLERANCE: Duration = Duration::from_millis(100);
    const KILLED_WRITER_LIMIT: Duration = Duration::from_secs(60);

    fn mono() -> AudioInfo {
        AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1)
    }

    fn tone(seconds: f64) -> impl Iterator<Item = (ffmpeg::frame::Audio, Duration)> {
        let total = (seconds * 48_000.0) as usize;
        (0..total).step_by(1024).map(move |written| {
            let samples = 1024usize.min(total - written);
            let mut frame =
                ffmpeg::frame::Audio::new(Sample::F32(Type::Packed), samples, ChannelLayout::MONO);
            frame.set_rate(48_000);
            frame.set_pts(Some(written as i64));
            for (index, value) in frame.data_mut(0)[..samples * 4]
                .chunks_exact_mut(4)
                .enumerate()
            {
                let position = (written + index) as f32 / 48_000.0;
                let sample = (position * std::f32::consts::TAU * 440.0).sin() * 0.25;
                value.copy_from_slice(&sample.to_ne_bytes());
            }
            (frame, Duration::from_secs_f64(written as f64 / 48_000.0))
        })
    }

    fn wait_to_be_killed() -> ! {
        println!("{KILLED_WRITER_READY}");
        std::thread::sleep(KILLED_WRITER_LIMIT * 2);
        std::process::exit(0)
    }

    fn write_sound_until_killed(path: PathBuf) -> ! {
        ffmpeg::init().unwrap();
        if path.extension().is_some_and(|extension| extension == "ogg") {
            let mut file = OggFile::init(path, OpusEncoder::factory(mono())).unwrap();
            for (frame, at) in tone(SOUND_SECS as f64) {
                file.queue_frame(frame, at).unwrap();
            }
            wait_to_be_killed()
        } else {
            let mut file = FragmentedAudioFile::init(path, mono()).unwrap();
            for (frame, at) in tone(SOUND_SECS as f64) {
                file.queue_frame(frame, at).unwrap();
            }
            wait_to_be_killed()
        }
    }

    /// Sound left by a writer process that was killed before it could finish.
    fn killed_sound(path: &Path) {
        use std::io::BufRead;

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([KILLED_WRITER_TEST, "--nocapture", "--test-threads=1"])
            .env(KILLED_WRITER, path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let ready = std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .any(|line| line.contains(KILLED_WRITER_READY));
            let _ = ready_tx.send(ready);
        });
        let ready = ready_rx.recv_timeout(KILLED_WRITER_LIMIT).unwrap_or(false);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            ready,
            "the writer was not ready within {KILLED_WRITER_LIMIT:?}"
        );
    }

    fn finished_ogg(path: &Path, seconds: f64) {
        ffmpeg::init().unwrap();
        let mut file = OggFile::init(path.to_path_buf(), OpusEncoder::factory(mono())).unwrap();
        for (frame, at) in tone(seconds) {
            file.queue_frame(frame, at).unwrap();
        }
        file.finish().unwrap().unwrap();
    }

    /// What a killed writer leaves of an MP4 whose index is only written at
    /// the end: the media bytes, and nothing that says how to read them.
    fn unindexed_mp4(seed: u8) -> Vec<u8> {
        let mut bytes = vec![0, 0, 0, 24];
        bytes.extend_from_slice(b"ftypmp42\0\0\0\0mp42isom");
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(b"mdat");
        bytes.extend((0..4096u32).map(|index| (index as u8).wrapping_mul(31).wrapping_add(seed)));
        bytes
    }

    fn write_in_progress_meta(project: &Path) {
        RecordingMeta {
            platform: None,
            project_path: project.to_path_buf(),
            pretty_name: "Interrupted recording".into(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: Vec::new(),
                    cursors: Cursors::default(),
                    status: Some(StudioRecordingStatus::InProgress),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
        }
        .save_for_project()
        .unwrap();
    }

    fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.insert(
                        path.strip_prefix(root).unwrap().to_path_buf(),
                        std::fs::read(&path).unwrap(),
                    );
                }
            }
        }
        files
    }

    fn decoded_sound(path: &Path) -> Duration {
        let mut input = ffmpeg::format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Audio).unwrap();
        let index = stream.index();
        let mut decoder = ffmpeg::codec::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .audio()
            .unwrap();
        let mut frame = ffmpeg::frame::Audio::empty();
        let mut seconds = 0.0;
        let mut count = |frame: &ffmpeg::frame::Audio| {
            seconds += frame.samples() as f64 / f64::from(frame.rate());
        };
        for (stream, packet) in input.packets() {
            if stream.index() != index {
                continue;
            }
            decoder.send_packet(&packet).unwrap();
            while decoder.receive_frame(&mut frame).is_ok() {
                count(&frame);
            }
        }
        decoder.send_eof().unwrap();
        while decoder.receive_frame(&mut frame).is_ok() {
            count(&frame);
        }
        Duration::from_secs_f64(seconds)
    }

    fn recovery_backup(project: &Path) -> PathBuf {
        std::fs::read_dir(project)
            .unwrap()
            .map(|entry| entry.unwrap().path().join("original-segments"))
            .find(|path| path.is_dir())
            .expect("the files the recording left stay in the recovery backup")
    }

    fn sound_only_segment(project: &Path, index: u32, start_times: Option<&str>) -> PathBuf {
        let segment = project.join(format!("content/segments/segment-{index}"));
        std::fs::create_dir_all(&segment).unwrap();
        if let Some(start_times) = start_times {
            std::fs::write(segment.join(SEGMENT_START_TIMES_FILE), start_times).unwrap();
        }
        segment
    }

    /// Leaves every fragment its size and its box structure, so it is still
    /// collected, and nothing in it that decodes.
    pub(super) fn blank_fragment_payloads(track: &Path) {
        let mut blanked = 0;
        for entry in std::fs::read_dir(track).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "m4s") {
                continue;
            }
            let mut bytes = std::fs::read(&path).unwrap();
            let payload = bytes
                .windows(4)
                .position(|window| window == b"mdat")
                .unwrap()
                + 4;
            bytes[payload..].fill(0);
            std::fs::write(&path, bytes).unwrap();
            blanked += 1;
        }
        assert!(blanked > 0);
    }

    /// How much of a track the editor's own alignment leaves reachable: what
    /// follows the offset it plays the track from.
    fn reachable(track: Duration, offset: f32) -> Duration {
        track.saturating_sub(Duration::from_secs_f32(offset.max(0.0)))
    }

    fn recovered_segments(recovered: &RecoveredRecording) -> &[MultipleSegment] {
        let StudioRecordingMeta::MultipleSegments { inner } = &recovered.meta else {
            panic!("recovery writes segmented metadata");
        };
        &inner.segments
    }

    /// Runs twice: as the test, and as the writer process `killed_sound` kills.
    #[test]
    fn a_killed_camera_take_recovers_its_sound_over_a_stand_in() {
        if let Some(path) = std::env::var_os(KILLED_WRITER) {
            write_sound_until_killed(path.into());
        }

        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = project.join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        std::fs::write(segment.join("display.mp4"), unindexed_mp4(1)).unwrap();
        std::fs::write(segment.join("camera.mp4"), unindexed_mp4(2)).unwrap();
        killed_sound(&segment.join("audio-input.ogg"));
        finished_ogg(&segment.join("system_audio.ogg"), 0.0);
        std::fs::write(
            segment.join(SEGMENT_START_TIMES_FILE),
            br#"{"display":0.25,"camera":0.25,"mic":0.5,"system_audio":null}"#,
        )
        .unwrap();
        write_in_progress_meta(project);

        let left_behind = files(&project.join("content/segments"));
        let sound = decoded_sound(&segment.join("audio-input.ogg"));
        assert!(
            sound >= Duration::from_secs(SOUND_SECS as u64 - 3),
            "{sound:?} of {SOUND_SECS}s reached the disk"
        );

        let incomplete = RecoveryManager::inspect_recording(project)
            .expect("a recording that kept its sound must be offered");
        assert_eq!(incomplete.recoverable_segments.len(), 1);
        assert!(incomplete.estimated_duration.abs_diff(sound) <= TOLERANCE);
        assert!(
            RecoveryManager::recover(&incomplete).is_err(),
            "only a salvage stands in for the picture"
        );
        assert!(
            files(&project.join("content/segments")) == left_behind,
            "offering a recording must not change it"
        );

        let recovered = RecoveryManager::salvage(&incomplete).unwrap();
        let [recovered_segment] = recovered_segments(&recovered) else {
            panic!("one segment was recorded");
        };
        assert!(recovered_segment.camera.is_none());
        assert!(recovered_segment.system_audio.is_none());
        assert!(recovered_segment.mic.is_some());

        let display = segment.join("display.mp4");
        assert!(probe_video_can_decode(&display).unwrap());
        let picture = get_media_duration(&display).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "the stand-in lasts {picture:?}, the sound {sound:?}"
        );
        assert_eq!(recovered_segment.display.start_time, Some(0.5));
        assert_eq!(
            recovered_segment.mic.as_ref().unwrap().start_time,
            Some(0.5)
        );

        let now = files(&segment);
        let left = |name: &str| left_behind[&Path::new("segment-0").join(name)].clone();
        assert!(
            now.keys().map(PathBuf::as_path).eq([
                "audio-input.ogg",
                "camera.mp4",
                "display.mp4",
                "start-times.json",
                "system_audio.ogg"
            ]
            .map(Path::new)),
            "the picture that was lost is kept once, in the backup: {:?}",
            now.keys()
        );
        for untouched in ["camera.mp4", "audio-input.ogg", "system_audio.ogg"] {
            assert!(now[Path::new(untouched)] == left(untouched), "{untouched}");
        }
        assert!(files(&recovery_backup(project)) == left_behind);
    }

    #[test]
    fn a_take_killed_on_a_still_screen_recovers_its_sound_over_a_stand_in() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = project.join("content/segments/segment-0");
        write_fragmented_track(&segment, "display");
        let display_dir = segment.join("display");
        for entry in std::fs::read_dir(&display_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name != "init.mp4") {
                std::fs::remove_file(path).unwrap();
            }
        }
        std::fs::write(display_dir.join("segment_000.m4s.tmp"), [0u8; 24]).unwrap();
        killed_sound(&segment.join("audio-input.m4a"));
        write_in_progress_meta(project);
        let left_behind = files(&project.join("content/segments"));

        let incomplete = RecoveryManager::inspect_recording(project)
            .expect("a recording that kept its sound must be offered");
        assert!(
            files(&project.join("content/segments")) == left_behind,
            "offering a recording must not change it"
        );

        let recovered = RecoveryManager::salvage(&incomplete).unwrap();
        let [recovered_segment] = recovered_segments(&recovered) else {
            panic!("one segment was recorded");
        };
        let mic = recovered_segment
            .mic
            .as_ref()
            .unwrap()
            .path
            .to_path(project);
        let sound = decoded_sound(&mic);
        assert!(
            sound >= Duration::from_secs(SOUND_SECS as u64 - 3),
            "{sound:?} of {SOUND_SECS}s was recovered"
        );
        let picture = get_media_duration(&segment.join("display.mp4")).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "the stand-in lasts {picture:?}, the sound {sound:?}"
        );
        assert!(
            !segment.join("display").exists(),
            "the fragment folder that closed no fragment is kept once, in the backup"
        );
        assert!(files(&recovery_backup(project)) == left_behind);
    }

    #[test]
    fn a_later_segment_that_kept_only_sound_joins_the_recovered_recording() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        let sound_only = project.join("content/segments/segment-1");
        std::fs::create_dir_all(&sound_only).unwrap();
        killed_sound(&sound_only.join("audio-input.ogg"));
        write_recording_meta(project, 1);

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        assert_eq!(incomplete.recoverable_segments.len(), 2);
        let error = RecoveryManager::require_recoverable_tracks(&incomplete).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Unrecoverable display segment 1"),
            "a finalize must still refuse to leave the segment out, got: {error}"
        );

        let recovered = RecoveryManager::salvage(&incomplete).unwrap();
        let segments = recovered_segments(&recovered);
        assert_eq!(segments.len(), 2);
        assert!(segments[0].mic.is_none());
        assert!(segments[1].mic.is_some());
        for segment in segments {
            assert!(probe_video_can_decode(&segment.display.path.to_path(project)).unwrap());
        }
        let sound = decoded_sound(&sound_only.join("audio-input.ogg"));
        let picture = get_media_duration(&sound_only.join("display.mp4")).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "{picture:?} {sound:?}"
        );
    }

    #[test]
    fn sound_cut_off_inside_a_page_is_still_recovered() {
        let directory = tempfile::tempdir().unwrap();
        let whole = directory.path().join("whole.ogg");
        finished_ogg(&whole, 6.0);
        let whole = std::fs::read(whole).unwrap();

        for cut in [
            whole.len() - 1,
            whole.len() - 211,
            whole.len() * 2 / 3,
            whole.len() / 2 + 7,
        ] {
            let project = directory.path().join(format!("cut-{cut}"));
            let segment = project.join("content/segments/segment-0");
            std::fs::create_dir_all(&segment).unwrap();
            std::fs::write(segment.join("display.mp4"), unindexed_mp4(3)).unwrap();
            let sound = segment.join("audio-input.ogg");
            std::fs::write(&sound, &whole[..cut]).unwrap();
            write_in_progress_meta(&project);

            assert!(probe_media_valid(&sound), "cut at {cut}");
            let joined = directory.path().join(format!("joined-{cut}.ogg"));
            concatenate_audio_to_ogg(std::slice::from_ref(&sound), &joined)
                .unwrap_or_else(|error| panic!("cut at {cut}: {error}"));
            assert!(
                decoded_sound(&joined).abs_diff(decoded_sound(&sound)) <= TOLERANCE,
                "cut at {cut}"
            );

            let incomplete = RecoveryManager::inspect_recording(&project)
                .unwrap_or_else(|| panic!("cut at {cut}: not offered"));
            RecoveryManager::salvage(&incomplete)
                .unwrap_or_else(|error| panic!("cut at {cut}: {error}"));
            let picture = get_media_duration(&segment.join("display.mp4")).unwrap();
            assert!(
                picture.abs_diff(decoded_sound(&sound)) <= TOLERANCE,
                "cut at {cut}: {picture:?}"
            );
        }
    }

    #[test]
    fn the_stand_in_starts_with_the_sound_the_metadata_times() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = project.join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        std::fs::write(segment.join("display.mp4"), unindexed_mp4(5)).unwrap();
        finished_ogg(&segment.join("audio-input.ogg"), 3.0);
        RecordingMeta {
            platform: None,
            project_path: project.to_path_buf(),
            pretty_name: "Interrupted recording".into(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: vec![MultipleSegment {
                        display: VideoMeta {
                            path: RelativePathBuf::from("content/segments/segment-0/display.mp4"),
                            fps: 30,
                            start_time: Some(0.5),
                            device_id: None,
                        },
                        camera: None,
                        mic: Some(AudioMeta {
                            path: RelativePathBuf::from(
                                "content/segments/segment-0/audio-input.ogg",
                            ),
                            start_time: Some(2.5),
                            device_id: None,
                            gap_summary: None,
                            digital_silence_ms: None,
                        }),
                        system_audio: None,
                        cursor: None,
                        keyboard: None,
                        display_notch: None,
                        audio_only: false,
                        cursor_shape_version: None,
                    }],
                    cursors: Cursors::default(),
                    status: Some(StudioRecordingStatus::Failed {
                        error: "display failed".into(),
                    }),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
        }
        .save_for_project()
        .unwrap();

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        let recovered = RecoveryManager::salvage(&incomplete).unwrap();
        let [recovered_segment] = recovered_segments(&recovered) else {
            panic!("one segment was recorded");
        };
        assert_eq!(recovered_segment.display.start_time, Some(2.5));
        assert_eq!(
            recovered_segment.mic.as_ref().unwrap().start_time,
            Some(2.5)
        );
        let sound = decoded_sound(&segment.join("audio-input.ogg"));
        let picture = get_media_duration(&segment.join("display.mp4")).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "the stand-in lasts {picture:?}, the sound {sound:?}"
        );
    }

    const BEFORE_THE_LOST_PICTURE: &str =
        r#"{"display":4.0,"camera":null,"mic":0.2,"system_audio":null}"#;

    #[test]
    fn sound_from_before_the_lost_picture_started_is_offered_and_recovered_whole() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = sound_only_segment(project, 0, Some(BEFORE_THE_LOST_PICTURE));
        std::fs::write(segment.join("display.mp4"), unindexed_mp4(6)).unwrap();
        finished_ogg(&segment.join("audio-input.ogg"), 3.3);
        write_in_progress_meta(project);
        let sound = decoded_sound(&segment.join("audio-input.ogg"));

        let incomplete = RecoveryManager::inspect_recording(project)
            .expect("a recording that kept its sound must be offered");
        assert!(incomplete.estimated_duration.abs_diff(sound) <= TOLERANCE);
        let recovered = RecoveryManager::salvage(&incomplete)
            .expect("a recording that is offered must be recovered");
        let [recovered_segment] = recovered_segments(&recovered) else {
            panic!("one segment was recorded");
        };
        assert_eq!(recovered_segment.display.start_time, Some(0.2));
        assert_eq!(recovered_segment.latest_start_time(), Some(0.2));
        let start_times = |path: PathBuf| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
        };
        assert_eq!(
            start_times(segment.join(SEGMENT_START_TIMES_FILE))["display"],
            0.2
        );
        assert_eq!(
            start_times(
                recovery_backup(project)
                    .join("segment-0")
                    .join(SEGMENT_START_TIMES_FILE)
            )["display"],
            4.0
        );
        let offsets = recovered_segment.calculate_audio_offsets();
        assert_eq!(reachable(sound, offsets.mic), sound);
        let picture = get_media_duration(&segment.join("display.mp4")).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "the stand-in lasts {picture:?}, the sound {sound:?}"
        );
    }

    #[test]
    fn a_resumed_segment_with_sound_from_before_its_picture_joins_the_recovery() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        let resumed = sound_only_segment(project, 1, Some(BEFORE_THE_LOST_PICTURE));
        finished_ogg(&resumed.join("audio-input.ogg"), 3.3);
        write_recording_meta(project, 1);

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        let recovered = RecoveryManager::salvage(&incomplete)
            .expect("the segment with picture must not be lost to the one without");
        let segments = recovered_segments(&recovered);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].display.start_time, Some(0.2));
        let sound = decoded_sound(&resumed.join("audio-input.ogg"));
        let picture = get_media_duration(&resumed.join("display.mp4")).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "{picture:?} {sound:?}"
        );
    }

    #[test]
    fn two_sound_tracks_keep_their_offset_under_one_stand_in() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = sound_only_segment(
            project,
            0,
            Some(r#"{"display":3.0,"camera":null,"mic":0.5,"system_audio":0.2}"#),
        );
        finished_ogg(&segment.join("audio-input.ogg"), 6.0);
        finished_ogg(&segment.join("system_audio.ogg"), 4.0);
        write_in_progress_meta(project);
        let mic = decoded_sound(&segment.join("audio-input.ogg"));
        let system_audio = decoded_sound(&segment.join("system_audio.ogg"));

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        let recovered = RecoveryManager::salvage(&incomplete).unwrap();
        let [recovered_segment] = recovered_segments(&recovered) else {
            panic!("one segment was recorded");
        };
        assert_eq!(recovered_segment.display.start_time, Some(0.2));
        assert_eq!(
            recovered_segment.mic.as_ref().unwrap().start_time,
            Some(0.5)
        );
        assert_eq!(
            recovered_segment.system_audio.as_ref().unwrap().start_time,
            Some(0.2)
        );

        let picture = get_media_duration(&segment.join("display.mp4")).unwrap();
        let span = mic + Duration::from_millis(300);
        assert!(
            picture.abs_diff(span) <= TOLERANCE,
            "the stand-in lasts {picture:?}, the sound runs {span:?}"
        );

        let offsets = recovered_segment.calculate_audio_offsets();
        assert!(
            (offsets.system_audio - offsets.mic - 0.3).abs() < 1e-3,
            "the tracks keep their 300 ms offset: {offsets:?}"
        );
        assert_eq!(reachable(mic, offsets.mic), mic);
        assert!(
            system_audio.saturating_sub(reachable(system_audio, offsets.system_audio))
                <= Duration::from_millis(301),
            "only what the system audio recorded before the microphone started is trimmed"
        );
        assert!(picture + TOLERANCE >= reachable(mic, offsets.mic));
    }

    #[test]
    fn a_segment_that_kept_sound_and_camera_recovers_both() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = sound_only_segment(project, 0, None);
        write_fragmented_track(&segment, "camera");
        finished_ogg(&segment.join("audio-input.ogg"), 3.0);
        write_in_progress_meta(project);

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        assert!(
            incomplete.recoverable_segments[0]
                .camera_fragments
                .is_some()
        );
        let recovered = RecoveryManager::salvage(&incomplete).unwrap();
        let [recovered_segment] = recovered_segments(&recovered) else {
            panic!("one segment was recorded");
        };
        let camera = recovered_segment
            .camera
            .as_ref()
            .unwrap()
            .path
            .to_path(project);
        assert!(probe_video_can_decode(&camera).unwrap());
        assert!(get_media_duration(&camera).unwrap() >= Duration::from_millis(1_900));
        let sound = decoded_sound(&segment.join("audio-input.ogg"));
        let picture = get_media_duration(&segment.join("display.mp4")).unwrap();
        assert!(
            picture.abs_diff(sound) <= TOLERANCE,
            "{picture:?} {sound:?}"
        );
    }

    #[test]
    fn a_segment_that_cannot_be_stood_in_for_is_left_out_beside_recorded_picture() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        let broken = sound_only_segment(project, 1, None);
        write_fragmented_track(&broken, "camera");
        blank_fragment_payloads(&broken.join("camera"));
        finished_ogg(&broken.join("audio-input.ogg"), 3.0);
        write_recording_meta(project, 1);
        let left_behind = files(&broken);

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        assert_eq!(incomplete.recoverable_segments.len(), 2);
        let recovered = RecoveryManager::salvage(&incomplete)
            .expect("the segment with picture must not be lost to the one without");
        let segments = recovered_segments(&recovered);
        assert_eq!(segments.len(), 1);
        assert!(probe_video_can_decode(&segments[0].display.path.to_path(project)).unwrap());
        assert!(
            files(&broken) == left_behind,
            "a segment that is left out is left as it was"
        );
    }

    #[test]
    fn a_stand_in_that_cannot_be_made_fails_a_recovery_without_recorded_picture() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = sound_only_segment(project, 0, None);
        write_fragmented_track(&segment, "camera");
        blank_fragment_payloads(&segment.join("camera"));
        finished_ogg(&segment.join("audio-input.ogg"), 3.0);
        write_in_progress_meta(project);
        let left_behind = files(&project.join("content/segments"));

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        assert!(RecoveryManager::salvage(&incomplete).is_err());
        assert!(files(&project.join("content/segments")) == left_behind);
    }

    /// A segment whose sound passes every check and then cannot be moved to
    /// its finished name, which a folder holds.
    fn segment_whose_sound_cannot_be_finished(project: &Path, index: u32) -> PathBuf {
        let segment = sound_only_segment(project, index, None);
        std::fs::create_dir_all(segment.join("audio-input")).unwrap();
        finished_ogg(&segment.join("audio-input/part.ogg"), 3.0);
        std::fs::create_dir_all(segment.join("audio-input.ogg")).unwrap();
        std::fs::write(segment.join("audio-input.ogg/held"), b"held").unwrap();
        segment
    }

    #[test]
    fn a_stand_in_segment_that_fails_while_it_is_finished_is_left_out_beside_recorded_picture() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("mixed");
        write_fragmented_track(&project.join("content/segments/segment-0"), "display");
        let broken = segment_whose_sound_cannot_be_finished(&project, 1);
        write_recording_meta(&project, 1);
        let left_behind = files(&broken);

        let incomplete = RecoveryManager::inspect_recording(&project).unwrap();
        assert_eq!(incomplete.recoverable_segments.len(), 2);
        let recovered = RecoveryManager::salvage(&incomplete)
            .expect("the segment with picture must not be lost to the one without");
        let segments = recovered_segments(&recovered);
        assert_eq!(segments.len(), 1);
        assert!(probe_video_can_decode(&segments[0].display.path.to_path(&project)).unwrap());
        assert!(
            files(&broken) == left_behind,
            "a segment that is left out is left as it was"
        );

        let alone = directory.path().join("alone");
        segment_whose_sound_cannot_be_finished(&alone, 0);
        write_in_progress_meta(&alone);
        let left_behind = files(&alone.join("content/segments"));
        let incomplete = RecoveryManager::inspect_recording(&alone).unwrap();
        assert!(RecoveryManager::salvage(&incomplete).is_err());
        assert!(files(&alone.join("content/segments")) == left_behind);
    }

    #[test]
    fn a_stand_in_minutes_long_is_seekable() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = sound_only_segment(project, 0, None);
        std::fs::write(segment.join("display.mp4"), unindexed_mp4(7)).unwrap();
        finished_ogg(&segment.join("audio-input.ogg"), 180.0);
        write_in_progress_meta(project);

        let incomplete = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::salvage(&incomplete).unwrap();
        let display = segment.join("display.mp4");
        let picture = get_media_duration(&display).unwrap();
        assert!(
            picture.abs_diff(Duration::from_secs(180)) <= TOLERANCE,
            "{picture:?}"
        );
        probe_video_seek_points(&display, EXPORT_SEEK_PROBE_SAMPLE_COUNT).unwrap();
    }

    fn audio_only_project(project: &Path, status: StudioRecordingStatus) {
        write_recording_meta(project, 1);
        let mut meta = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut meta.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.audio_only = true;
        inner.status = Some(status);
        inner.segments[0].system_audio = Some(AudioMeta {
            path: "content/segments/segment-0/system_audio.ogg".into(),
            start_time: None,
            device_id: None,
            gap_summary: None,
            digital_silence_ms: None,
        });
        meta.save_for_project().unwrap();
    }

    #[test]
    fn failed_audio_only_capture_keeps_the_recorded_microphone() {
        for invalid in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let project = directory.path();
            let segment = sound_only_segment(project, 0, None);
            finished_ogg(&segment.join("audio-input.ogg"), 3.0);
            crate::sources::standin_for_span(&segment.join("display.mp4"), Duration::from_secs(3))
                .unwrap();
            if invalid {
                std::fs::write(segment.join("system_audio.ogg"), []).unwrap();
            }
            audio_only_project(
                project,
                StudioRecordingStatus::Failed {
                    error: "system audio".into(),
                },
            );
            let inspected = RecoveryManager::inspect_recording(project).unwrap();
            let recovered = RecoveryManager::salvage_recorded_picture(&inspected).unwrap();
            let segment = &recovered_segments(&recovered)[0];
            assert!(segment.mic.is_some());
            assert!(segment.system_audio.is_none());
        }
    }

    #[test]
    fn a_saved_audio_clip_follows_its_source_past_an_empty_segment() {
        check_saved_audio_clip(Some(0.25), true);
        check_saved_audio_clip(None, true);
        check_saved_audio_clip(Some(0.25), false);
    }

    fn check_saved_audio_clip(mic_offset: Option<f32>, saved_timeline: bool) {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        sound_only_segment(project, 0, None);
        let segment = sound_only_segment(project, 1, None);
        finished_ogg(&segment.join("audio-input.ogg"), 3.0);
        write_recording_meta(project, 2);
        let mut meta = RecordingMeta::load_for_project(project).unwrap();
        let RecordingMetaInner::Studio(studio) = &mut meta.inner else {
            panic!()
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
            panic!()
        };
        inner.audio_only = true;
        inner.status = Some(StudioRecordingStatus::Failed {
            error: "capture".into(),
        });
        meta.save_for_project().unwrap();
        let mut config = ProjectConfiguration::for_new_project();
        config.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{"recordingSegment": 1, "start": 1.0, "end": 2.0, "timescale": 1.0}],
                "zoomSegments": []
            }))
            .unwrap(),
        );
        if !saved_timeline {
            config.timeline = None;
        }
        config.captions = Some(cap_project::CaptionsData {
            segments: [Some(0), Some(1), None]
                .into_iter()
                .map(|recording_clip| cap_project::CaptionSegment {
                    recording_clip,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        config.clips = vec![cap_project::ClipConfiguration::default()];
        if let Some(mic) = mic_offset {
            config.clips.push(cap_project::ClipConfiguration {
                index: 1,
                offsets: cap_project::ClipOffsets {
                    mic,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        config.markers = vec![
            cap_project::TimelineMarker::new(0, 0.5),
            cap_project::TimelineMarker::new(1, 1.5),
        ];
        config.write(project).unwrap();
        let inspected = RecoveryManager::inspect_recording(project).unwrap();
        RecoveryManager::salvage(&inspected).unwrap();
        let saved = ProjectConfiguration::load(project).unwrap();
        let clip = &saved.timeline.unwrap().segments[0];
        assert_eq!(clip.recording_clip, 0);
        if saved_timeline {
            assert_eq!((clip.start, clip.end), (1.0, 2.0));
        }
        let captions = saved.captions.unwrap().segments;
        assert_eq!(captions.len(), 2);
        assert_eq!(captions[0].recording_clip, Some(0));
        assert_eq!(captions[1].recording_clip, None);
        assert_eq!(saved.clips.len(), 1);
        assert_eq!(
            (saved.clips[0].index, saved.clips[0].offsets.mic),
            (0, mic_offset.unwrap_or_default())
        );
        assert_eq!(saved.markers.len(), 1);
        assert_eq!(
            (saved.markers[0].recording_clip, saved.markers[0].time),
            (0, 1.5)
        );
    }

    #[test]
    fn a_saved_audio_clip_does_not_grow_when_more_sound_arrives() {
        for status in [
            StudioRecordingStatus::InProgress,
            StudioRecordingStatus::NeedsRemux,
        ] {
            let directory = tempfile::tempdir().unwrap();
            let project = directory.path();
            let segment = sound_only_segment(project, 0, None);
            finished_ogg(&segment.join("system_audio.ogg"), 3.0);
            crate::sources::standin_for_span(
                &segment.join("display.mp4"),
                Duration::from_millis(500),
            )
            .unwrap();
            audio_only_project(project, status);
            let mut config = ProjectConfiguration::for_new_project();
            config.timeline = Some(serde_json::from_value(serde_json::json!({
                "segments": [{"recordingSegment": 0, "start": 0.1, "end": 0.5, "timescale": 1.0}],
                "zoomSegments": []
            })).unwrap());
            config.write(project).unwrap();
            assert!(RecoveryManager::remux_if_needed(project).unwrap());
            let saved = ProjectConfiguration::load(project)
                .unwrap()
                .timeline
                .unwrap();
            assert_eq!(saved.segments.len(), 1);
            assert_eq!((saved.segments[0].start, saved.segments[0].end), (0.1, 0.5));
        }
    }

    #[test]
    fn interrupted_audio_only_recovery_waits_for_all_tracks_and_keeps_the_longer_one() {
        for earlier_display in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let project = directory.path();
            let segment = sound_only_segment(project, 0, None);
            finished_ogg(&segment.join("audio-input.ogg"), 0.5);
            audio_only_project(project, StudioRecordingStatus::NeedsRemux);
            let display = segment.join("display.mp4");
            if earlier_display {
                crate::sources::standin_for_span(&display, Duration::from_millis(500)).unwrap();
            }
            let before = files(&segment);
            let inspected = RecoveryManager::inspect_recording(project).unwrap();
            assert!(!inspected.estimated_duration.is_zero());
            assert!(files(&segment) == before);
            assert!(RecoveryManager::remux_if_needed(project).is_err());
            assert!(files(&segment) == before);

            finished_ogg(&segment.join("system_audio.ogg"), 3.0);
            assert!(RecoveryManager::audio_only_needs_recovery(
                project,
                &inspected.meta
            ));
            assert!(RecoveryManager::remux_if_needed(project).unwrap());
            assert!(!RecoveryManager::audio_only_needs_recovery(
                project,
                &inspected.meta
            ));
            let span = get_media_duration(&display).unwrap();
            assert!(
                span.abs_diff(Duration::from_secs(3)) <= TOLERANCE,
                "{span:?}"
            );
            assert!(!RecoveryManager::remux_if_needed(project).unwrap());
        }
    }

    #[test]
    fn finishing_a_stopped_recording_leaves_one_with_sound_only_alone() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = sound_only_segment(project, 0, None);
        std::fs::write(segment.join("display.mp4"), unindexed_mp4(8)).unwrap();
        finished_ogg(&segment.join("audio-input.ogg"), 3.0);
        write_in_progress_meta(project);
        let before = files(project);

        assert!(matches!(
            RecoveryManager::remux_if_needed(project),
            Ok(false)
        ));
        let mut after = files(project);
        after.remove(Path::new(".recovery.lock"));
        assert!(after == before, "nothing may be written");
    }

    #[test]
    fn a_salvage_of_recorded_picture_makes_no_stand_in() {
        let directory = tempfile::tempdir().unwrap();
        let sound_only = directory.path().join("sound-only");
        let segment = sound_only_segment(&sound_only, 0, None);
        finished_ogg(&segment.join("audio-input.ogg"), 3.0);
        write_in_progress_meta(&sound_only);
        let left_behind = files(&sound_only.join("content"));
        let incomplete = RecoveryManager::inspect_recording(&sound_only).unwrap();
        assert!(!incomplete.has_recorded_picture());
        assert!(matches!(
            RecoveryManager::salvage_recorded_picture(&incomplete),
            Err(RecoveryError::NoRecoverableSegments)
        ));
        assert!(files(&sound_only.join("content")) == left_behind);

        let mixed = directory.path().join("mixed");
        write_fragmented_track(&mixed.join("content/segments/segment-0"), "display");
        let later = sound_only_segment(&mixed, 1, None);
        finished_ogg(&later.join("audio-input.ogg"), 3.0);
        write_recording_meta(&mixed, 1);
        let left_behind = files(&later);
        let incomplete = RecoveryManager::inspect_recording(&mixed).unwrap();
        assert!(incomplete.has_recorded_picture());
        let recovered = RecoveryManager::salvage_recorded_picture(&incomplete).unwrap();
        assert_eq!(recovered_segments(&recovered).len(), 1);
        assert!(files(&later) == left_behind);
    }

    #[test]
    fn a_scrap_of_sound_without_picture_is_not_offered() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let segment = project.join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        std::fs::write(segment.join("display.mp4"), unindexed_mp4(4)).unwrap();
        finished_ogg(&segment.join("audio-input.ogg"), 0.5);
        write_in_progress_meta(project);

        assert!(RecoveryManager::inspect_recording(project).is_none());
    }
}

#[cfg(test)]
mod required_track_failure_recovery_tests {
    use super::*;

    #[test]
    fn diagnostics_failure_blocks_recovery_without_modifying_partial_media() {
        let directory = tempfile::tempdir().unwrap();
        let media = directory.path().join("partial.m4a");
        std::fs::write(&media, b"preserved").unwrap();
        std::fs::write(directory.path().join("recording-diagnostics.json"),
            br#"{"version":1,"segments":[{"trackFailures":[{"track":"microphone","stage":"runtime","error":"failed"}]}]}"#).unwrap();
        assert!(RecoveryManager::require_no_track_failure(directory.path()).is_err());
        assert_eq!(std::fs::read(media).unwrap(), b"preserved");
    }

    #[test]
    fn unknown_or_unreadable_diagnostics_cannot_authorize_recovery() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("recording-diagnostics.json");
        for raw in [b"not-json".as_slice(), b"{}".as_slice()] {
            std::fs::write(&path, raw).unwrap();
            assert!(RecoveryManager::require_no_track_failure(directory.path()).is_err());
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(RecoveryManager::require_no_track_failure(directory.path()).is_err());
    }

    #[test]
    fn recording_without_failure_diagnostics_remains_eligible() {
        let directory = tempfile::tempdir().unwrap();
        assert!(RecoveryManager::require_no_track_failure(directory.path()).is_ok());
    }
}

#[cfg(test)]
mod transactional_recovery_tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom};

    fn publication_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temporary = tempfile::tempdir().unwrap();
        let project = temporary.path().join("project");
        let workspace = project.join(format!(".recovery-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(project.join("content/segments")).unwrap();
        create_private_recovery_dir(&workspace).unwrap();
        std::fs::create_dir_all(workspace.join("staged/content/segments")).unwrap();
        std::fs::write(project.join("content/segments/raw.m4s"), b"original raw").unwrap();
        std::fs::write(project.join("recording-meta.json"), b"original status").unwrap();
        std::fs::write(project.join("project-config.json"), b"original config").unwrap();
        std::fs::write(
            workspace.join("staged/content/segments/display.mp4"),
            b"validated output",
        )
        .unwrap();
        std::fs::write(workspace.join("staged/recording-meta.json"), b"complete").unwrap();
        std::fs::write(
            workspace.join("staged/project-config.json"),
            b"validated config",
        )
        .unwrap();
        (temporary, project, workspace)
    }

    fn interrupt_publication(project: &Path, workspace: &Path, after: usize) {
        let _lock = RecoveryLock::acquire(project).unwrap();
        let mut calls = 0;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            publish_recovery_with(project, workspace, |source, destination| {
                assert_ne!(after, 0, "interrupted before the first rename");
                std::fs::rename(source, destination)?;
                calls += 1;
                assert_ne!(calls, after, "interrupted after publication rename");
                Ok(())
            })
        }));
        assert!(result.is_err());
        assert!(project.join(RECOVERY_PUBLICATION).is_file());
        assert!(workspace.join(RECOVERY_PUBLICATION_RECEIPT).is_file());
    }

    fn publication_fixture_with_version(
        version: u32,
        had_config: bool,
    ) -> (tempfile::TempDir, PathBuf, PathBuf) {
        publication_fixture_with_receipt(version, had_config, false)
    }

    fn publication_fixture_with_receipt(
        version: u32,
        had_config: bool,
        apple_double: bool,
    ) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let fixture = publication_fixture();
        let (_, project, workspace) = &fixture;
        if !had_config {
            std::fs::remove_file(project.join("project-config.json")).unwrap();
        }
        if apple_double {
            std::fs::write(
                project.join("content/segments/._raw.m4s"),
                b"\x00\x05\x16\x07",
            )
            .unwrap();
        }
        interrupt_publication(project, workspace, 0);
        let stamp_version = match version {
            1 => RecoveryPublicationStampVersion::V1,
            2 => RecoveryPublicationStampVersion::V2,
            3 => RecoveryPublicationStampVersion::V3,
            _ => unreachable!(),
        };
        let receipt = RecoveryPublication {
            version,
            project: project.canonicalize().unwrap(),
            workspace: workspace.file_name().unwrap().to_str().unwrap().into(),
            original: recovery_publication_state_for_version(project, stamp_version).unwrap(),
            staged: recovery_publication_state_for_version(
                &workspace.join("staged"),
                stamp_version,
            )
            .unwrap(),
        };
        let bytes = serde_json::to_vec(&receipt).unwrap();
        std::fs::write(project.join(RECOVERY_PUBLICATION), &bytes).unwrap();
        std::fs::write(workspace.join(RECOVERY_PUBLICATION_RECEIPT), bytes).unwrap();
        fixture
    }

    #[test]
    fn publication_receipt_versions_reconcile_without_changing_originals() {
        for version in [1, 2, 3] {
            for had_config in [false, true] {
                let (_temporary, project, workspace) =
                    publication_fixture_with_version(version, had_config);
                let original = recovery_snapshot(&project).unwrap();
                let receipt = std::fs::read(workspace.join(RECOVERY_PUBLICATION_RECEIPT)).unwrap();
                let _lock = RecoveryLock::acquire(&project).unwrap();
                assert_eq!(recovery_snapshot(&project).unwrap(), original);
                assert!(!project.join(RECOVERY_PUBLICATION).exists());
                assert_eq!(
                    std::fs::read(workspace.join(RECOVERY_PUBLICATION_RECEIPT)).unwrap(),
                    receipt
                );
            }
        }
    }

    #[test]
    fn only_v3_publication_stamps_leave_out_apple_double_entries() {
        let temporary = tempfile::tempdir().unwrap();
        let segments = temporary.path().join("segments");
        std::fs::create_dir(&segments).unwrap();
        std::fs::write(segments.join("raw.m4s"), b"original raw").unwrap();
        let modified = segments.metadata().unwrap().modified().unwrap();
        let versions = [
            RecoveryPublicationStampVersion::V1,
            RecoveryPublicationStampVersion::V2,
            RecoveryPublicationStampVersion::V3,
        ];
        let before = versions.map(|version| {
            recovery_publication_segments_stamp(&segments, version)
                .unwrap()
                .unwrap()
        });

        std::fs::write(segments.join("._raw.m4s"), b"\x00\x05\x16\x07").unwrap();
        let mut directory = std::fs::OpenOptions::new();
        directory.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            directory
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        directory
            .open(&segments)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let after = versions.map(|version| {
            recovery_publication_segments_stamp(&segments, version)
                .unwrap()
                .unwrap()
        });

        assert_ne!(before[0], after[0]);
        assert_ne!(before[1], after[1]);
        assert_eq!(before[2], after[2]);
    }

    #[test]
    fn publication_receipts_reconcile_with_apple_double_entries_present() {
        for version in [1, 2, 3] {
            let (_temporary, project, workspace) =
                publication_fixture_with_receipt(version, true, true);
            let original = recovery_snapshot(&project).unwrap();
            let receipt = std::fs::read(workspace.join(RECOVERY_PUBLICATION_RECEIPT)).unwrap();
            let _lock = RecoveryLock::acquire(&project).unwrap();
            assert_eq!(recovery_snapshot(&project).unwrap(), original);
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
            assert_eq!(
                std::fs::read(workspace.join(RECOVERY_PUBLICATION_RECEIPT)).unwrap(),
                receipt
            );
        }
    }

    #[test]
    fn publication_receipt_versions_retain_conflict_guards() {
        use std::io::Write;

        for version in [1, 2, 3] {
            for changed in [
                "raw", "added", "removed", "metadata", "config", "stamp", "receipt",
            ] {
                let (_temporary, project, workspace) =
                    publication_fixture_with_version(version, true);
                match changed {
                    "raw" => {
                        let path = project.join("content/segments/raw.m4s");
                        let modified = path.metadata().unwrap().modified().unwrap();
                        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
                        file.set_len(0).unwrap();
                        file.write_all(b"different raw length with original modification time")
                            .unwrap();
                        file.set_times(std::fs::FileTimes::new().set_modified(modified))
                            .unwrap();
                    }
                    "added" => {
                        std::fs::create_dir(project.join("content/segments/unrelated")).unwrap();
                    }
                    "removed" => {
                        std::fs::remove_file(project.join("content/segments/raw.m4s")).unwrap();
                    }
                    "metadata" | "config" => {
                        let name = if changed == "metadata" {
                            "recording-meta.json"
                        } else {
                            "project-config.json"
                        };
                        let path = project.join(name);
                        let mut bytes = std::fs::read(&path).unwrap();
                        bytes[0] ^= 1;
                        std::fs::write(path, bytes).unwrap();
                    }
                    "stamp" => {
                        let path = project.join(RECOVERY_PUBLICATION);
                        let mut receipt: RecoveryPublication =
                            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                        receipt.original.segments.as_mut().unwrap()[0] ^= 1;
                        let bytes = serde_json::to_vec(&receipt).unwrap();
                        std::fs::write(path, &bytes).unwrap();
                        std::fs::write(workspace.join(RECOVERY_PUBLICATION_RECEIPT), bytes)
                            .unwrap();
                    }
                    "receipt" => {
                        std::fs::write(
                            workspace.join(RECOVERY_PUBLICATION_RECEIPT),
                            b"different receipt",
                        )
                        .unwrap();
                    }
                    _ => unreachable!(),
                }
                let before = recovery_snapshot(&project).unwrap();
                assert!(RecoveryLock::acquire(&project).is_err());
                assert_eq!(recovery_snapshot(&project).unwrap(), before);
                assert!(project.join(RECOVERY_PUBLICATION).is_file());
                assert!(workspace.join(RECOVERY_PUBLICATION_RECEIPT).is_file());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn legacy_publication_receipts_never_fall_back_to_version_two_stamps() {
        let (_temporary, project, workspace) = publication_fixture_with_version(2, true);
        let legacy =
            recovery_publication_state_for_version(&project, RecoveryPublicationStampVersion::V1)
                .unwrap();
        let path = project.join(RECOVERY_PUBLICATION);
        let mut receipt: RecoveryPublication =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(legacy.segments != receipt.original.segments);
        receipt.version = 1;
        let bytes = serde_json::to_vec(&receipt).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(workspace.join(RECOVERY_PUBLICATION_RECEIPT), &bytes).unwrap();
        let before = recovery_snapshot(&project).unwrap();
        assert!(RecoveryLock::acquire(&project).is_err());
        assert_eq!(recovery_snapshot(&project).unwrap(), before);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    fn scannable_publication_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (temporary, project, workspace) = publication_fixture();
        let meta = RecordingMeta {
            platform: None,
            project_path: project.clone(),
            pretty_name: "Interrupted publication".into(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: Vec::new(),
                    cursors: Cursors::default(),
                    status: Some(StudioRecordingStatus::NeedsRemux),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
        };
        meta.save_for_project().unwrap();
        let display = project.join("content/segments/segment-0/display");
        std::fs::create_dir_all(&display).unwrap();
        std::fs::write(display.join("init.mp4"), [0; 128]).unwrap();
        let mut fragment = Vec::new();
        for kind in [b"moof", b"mdat"] {
            fragment.extend_from_slice(&72_u32.to_be_bytes());
            fragment.extend_from_slice(kind);
            fragment.extend_from_slice(&[0; 64]);
        }
        std::fs::write(display.join("segment_001.m4s"), fragment).unwrap();
        let staged_segment = workspace.join("staged/content/segments/segment-0");
        std::fs::create_dir_all(&staged_segment).unwrap();
        copy_recovery_input(&display, &staged_segment.join("display")).unwrap();
        (temporary, project, workspace)
    }

    fn interrupt_publication_rollback(
        project: &Path,
        workspace: &Path,
        failure: usize,
        interruption: usize,
        before_rename: bool,
    ) {
        let _lock = RecoveryLock::acquire(project).unwrap();
        let mut calls = 0;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            publish_recovery_with(project, workspace, |source, destination| {
                calls += 1;
                if calls == failure {
                    return Err(std::io::Error::other("injected publication rename failure"));
                }
                assert!(
                    !before_rename || calls != interruption,
                    "interrupted before rollback rename"
                );
                std::fs::rename(source, destination)?;
                assert!(
                    before_rename || calls != interruption,
                    "interrupted after rollback rename"
                );
                Ok(())
            })
        }));
        assert!(result.is_err());
        assert_eq!(calls, interruption);
        assert!(project.join(RECOVERY_PUBLICATION).is_file());
    }

    #[test]
    fn interrupted_rollback_reconciles_and_relaunches_at_every_rename_boundary() {
        for had_config in [false, true] {
            for failure in 2..=4 {
                let last_rollback = match failure {
                    2 => 3,
                    3 => 5,
                    4 if had_config => 7,
                    4 => 6,
                    _ => unreachable!(),
                };
                for interruption in (failure + 1)..=last_rollback {
                    for before_rename in [false, true] {
                        let (temporary, project, workspace) = scannable_publication_fixture();
                        if !had_config {
                            std::fs::remove_file(project.join("project-config.json")).unwrap();
                        }
                        let original = recovery_snapshot(&project).unwrap();
                        let original_state = recovery_publication_state(&project).unwrap();
                        let staged_state =
                            recovery_publication_state(&workspace.join("staged")).unwrap();
                        interrupt_publication_rollback(
                            &project,
                            &workspace,
                            failure,
                            interruption,
                            before_rename,
                        );
                        let lock = RecoveryLock::acquire(&project).unwrap();
                        let current = recovery_publication_state(&project).unwrap();
                        assert_eq!(current.meta, original_state.meta);
                        assert!(
                            current.segments == original_state.segments
                                || current.segments == staged_state.segments
                        );
                        let raw = if project.join("content/segments/raw.m4s").is_file() {
                            project.join("content/segments")
                        } else {
                            workspace.join("original-segments")
                        };
                        for (path, entry) in &original {
                            if let (Ok(relative), Some(entry)) =
                                (path.strip_prefix("content/segments"), entry)
                            {
                                let backup = raw.join(relative);
                                match entry {
                                    RecoverySnapshotEntry::ContentHash(digest) => {
                                        assert_eq!(
                                            blake3::hash(&std::fs::read(&backup).unwrap())
                                                .as_bytes(),
                                            digest
                                        );
                                    }
                                    RecoverySnapshotEntry::Media(stamp) => {
                                        assert_eq!(
                                            recovery_media_stamp(
                                                &backup,
                                                &std::fs::metadata(&backup).unwrap()
                                            )
                                            .unwrap(),
                                            *stamp
                                        );
                                    }
                                }
                            }
                        }
                        assert!(!project.join(RECOVERY_PUBLICATION).exists());
                        assert!(workspace.join(RECOVERY_PUBLICATION_RECEIPT).is_file());
                        drop(lock);
                        let before_scan = recovery_snapshot(&project).unwrap();
                        let found = RecoveryManager::find_incomplete(temporary.path());
                        assert_eq!(found.len(), 1);
                        assert!(matches!(
                            found[0].meta.studio_meta().unwrap().status(),
                            StudioRecordingStatus::NeedsRemux
                        ));
                        assert_eq!(recovery_snapshot(&project).unwrap(), before_scan);
                        let _lock = RecoveryLock::acquire(&project).unwrap();
                        assert_eq!(recovery_snapshot(&project).unwrap(), before_scan);
                    }
                }
            }
        }
    }

    #[test]
    fn fully_restored_rollback_finishes_its_journal_without_changing_originals() {
        for had_config in [false, true] {
            let (temporary, project, workspace) = scannable_publication_fixture();
            if !had_config {
                std::fs::remove_file(project.join("project-config.json")).unwrap();
            }
            let original = recovery_snapshot(&project).unwrap();
            interrupt_publication_rollback(
                &project,
                &workspace,
                4,
                if had_config { 7 } else { 6 },
                false,
            );
            assert_eq!(recovery_snapshot(&project).unwrap(), original);
            assert!(!workspace.join("original-segments").exists());
            assert!(!workspace.join("original-project-config.json").exists());
            assert!(!workspace.join("staged/project-config.json").exists());
            assert_eq!(RecoveryManager::find_incomplete(temporary.path()).len(), 1);
            assert_eq!(recovery_snapshot(&project).unwrap(), original);
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
            assert!(workspace.join(RECOVERY_PUBLICATION_RECEIPT).is_file());
            assert!(RecoveryManager::inspect_recording(&project).is_some());
            assert!(RecoveryManager::find_incomplete_single(&project).is_some());
            assert_eq!(recovery_snapshot(&project).unwrap(), original);
        }
    }

    #[test]
    fn rollback_layout_still_refuses_conflicts_and_changed_generation_evidence() {
        for had_config in [false, true] {
            for changed in ["canonical", "metadata", "config", "staged", "receipt"] {
                let (temporary, project, workspace) = scannable_publication_fixture();
                if !had_config {
                    std::fs::remove_file(project.join("project-config.json")).unwrap();
                }
                interrupt_publication_rollback(
                    &project,
                    &workspace,
                    4,
                    if had_config { 6 } else { 5 },
                    false,
                );
                match changed {
                    "canonical" => {
                        std::fs::create_dir(project.join("content/segments")).unwrap();
                        std::fs::write(project.join("content/segments/unrelated"), b"unrelated")
                            .unwrap();
                    }
                    "metadata" => {
                        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
                        meta.pretty_name = "Different recording generation".into();
                        meta.save_for_project().unwrap();
                    }
                    "config" => std::fs::write(
                        project.join("project-config.json"),
                        b"different configuration",
                    )
                    .unwrap(),
                    "staged" => std::fs::write(
                        workspace.join("staged/content/segments/display.mp4"),
                        b"different staged data",
                    )
                    .unwrap(),
                    "receipt" => std::fs::write(
                        workspace.join(RECOVERY_PUBLICATION_RECEIPT),
                        b"different receipt",
                    )
                    .unwrap(),
                    _ => unreachable!(),
                }
                let before = recovery_snapshot(&project).unwrap();
                assert!(RecoveryLock::acquire(&project).is_err());
                assert!(RecoveryManager::find_incomplete(temporary.path()).is_empty());
                assert_eq!(recovery_snapshot(&project).unwrap(), before);
                assert_eq!(
                    std::fs::read(workspace.join("original-segments/raw.m4s")).unwrap(),
                    b"original raw"
                );
                assert!(project.join(RECOVERY_PUBLICATION).is_file());
                assert!(matches!(
                    RecordingMeta::load_for_project(&project)
                        .unwrap()
                        .studio_meta()
                        .unwrap()
                        .status(),
                    StudioRecordingStatus::NeedsRemux
                ));
            }
        }
    }

    #[test]
    fn interrupted_publication_reconciles_every_completed_rename_without_inventing_status() {
        for after in 0..=4 {
            let (_temporary, project, workspace) = publication_fixture();
            let original = recovery_snapshot(&project).unwrap();
            interrupt_publication(&project, &workspace, after);
            let _lock = RecoveryLock::acquire(&project).unwrap();
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
            assert!(workspace.join(RECOVERY_PUBLICATION_RECEIPT).is_file());
            // Replacing the metadata commits; anything short of it rolls back.
            if after <= 3 {
                assert_eq!(recovery_snapshot(&project).unwrap(), original);
            } else {
                assert_eq!(
                    std::fs::read(project.join("content/segments/display.mp4")).unwrap(),
                    b"validated output"
                );
                assert_eq!(
                    std::fs::read(workspace.join("original-segments/raw.m4s")).unwrap(),
                    b"original raw"
                );
            }
            assert_eq!(
                std::fs::read(project.join("recording-meta.json")).unwrap(),
                if after < 4 {
                    &b"original status"[..]
                } else {
                    &b"complete"[..]
                }
            );
        }
    }

    #[test]
    fn relaunch_scan_restores_first_rename_and_keeps_recording_recoverable() {
        let (temporary, project, workspace) = scannable_publication_fixture();
        let original = recovery_snapshot(&project).unwrap();
        interrupt_publication(&project, &workspace, 1);
        assert!(!project.join("content/segments").exists());
        let found = RecoveryManager::find_incomplete(temporary.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].project_path, project);
        assert!(matches!(
            found[0].meta.studio_meta().unwrap().status(),
            StudioRecordingStatus::NeedsRemux
        ));
        assert_eq!(recovery_snapshot(&project).unwrap(), original);
        assert!(RecoveryManager::inspect_recording(&project).is_some());
        assert!(RecoveryManager::find_incomplete_single(&project).is_some());
    }

    #[test]
    fn relaunch_after_segments_install_rolls_back_to_the_original_layout() {
        for after in [2, 3] {
            let (temporary, project, workspace) = scannable_publication_fixture();
            let original = recovery_snapshot(&project).unwrap();
            interrupt_publication(&project, &workspace, after);
            assert_eq!(RecoveryManager::find_incomplete(temporary.path()).len(), 1);
            assert_eq!(recovery_snapshot(&project).unwrap(), original);
            assert!(!workspace.join("original-segments").exists());
            assert!(
                workspace
                    .join("staged/content/segments/display.mp4")
                    .is_file()
            );
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
            assert!(workspace.join(RECOVERY_PUBLICATION_RECEIPT).is_file());
        }
    }

    #[test]
    fn interrupted_restoration_is_idempotent_and_receipt_generation_must_match() {
        let (_temporary, project, workspace) = publication_fixture();
        let original = recovery_snapshot(&project).unwrap();
        interrupt_publication(&project, &workspace, 1);
        std::fs::rename(
            workspace.join("original-segments"),
            project.join("content/segments"),
        )
        .unwrap();
        let receipt = workspace.join(RECOVERY_PUBLICATION_RECEIPT);
        let bytes = std::fs::read(&receipt).unwrap();
        std::fs::write(&receipt, b"different generation").unwrap();
        assert!(RecoveryLock::acquire(&project).is_err());
        assert_eq!(recovery_snapshot(&project).unwrap(), original);
        assert!(project.join(RECOVERY_PUBLICATION).is_file());
        std::fs::write(receipt, bytes).unwrap();
        let _lock = RecoveryLock::acquire(&project).unwrap();
        assert_eq!(recovery_snapshot(&project).unwrap(), original);
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
    }

    #[test]
    fn interrupted_publication_without_original_config_preserves_that_state() {
        for after in 0..=3 {
            let (_temporary, project, workspace) = publication_fixture();
            std::fs::remove_file(project.join("project-config.json")).unwrap();
            interrupt_publication(&project, &workspace, after);
            let _lock = RecoveryLock::acquire(&project).unwrap();
            assert!(!project.join("project-config.json").exists());
            assert_eq!(
                std::fs::read(project.join("recording-meta.json")).unwrap(),
                b"original status"
            );
        }
    }

    #[test]
    fn interrupted_publication_with_an_identical_staged_config_rolls_back() {
        for after in 1..=3 {
            let (_temporary, project, workspace) = publication_fixture();
            std::fs::write(
                workspace.join("staged/project-config.json"),
                b"original config",
            )
            .unwrap();
            let original = recovery_snapshot(&project).unwrap();
            interrupt_publication(&project, &workspace, after);
            let _lock = RecoveryLock::acquire(&project).unwrap();
            assert_eq!(recovery_snapshot(&project).unwrap(), original, "{after}");
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
            assert!(!workspace.join("original-segments").exists());
        }
    }

    #[test]
    fn interrupted_publication_never_overwrites_conflicting_canonical_segments() {
        for conflicting_file in [false, true] {
            let (_temporary, project, workspace) = publication_fixture();
            interrupt_publication(&project, &workspace, 1);
            std::fs::create_dir(project.join("content/segments")).unwrap();
            if conflicting_file {
                std::fs::write(project.join("content/segments/unrelated"), b"unrelated").unwrap();
            }
            let before = recovery_snapshot(&project).unwrap();
            assert!(RecoveryLock::acquire(&project).is_err());
            assert_eq!(recovery_snapshot(&project).unwrap(), before);
            assert_eq!(
                std::fs::read(workspace.join("original-segments/raw.m4s")).unwrap(),
                b"original raw"
            );
            assert!(project.join(RECOVERY_PUBLICATION).is_file());
        }
    }

    #[test]
    fn stale_publication_metadata_or_tree_keeps_evidence_and_does_not_mark_failed() {
        for changed in ["recording-meta.json", "original-segments/raw.m4s"] {
            let (temporary, project, workspace) = scannable_publication_fixture();
            interrupt_publication(&project, &workspace, 1);
            let target = if changed == "recording-meta.json" {
                let mut meta = RecordingMeta::load_for_project(&project).unwrap();
                meta.pretty_name = "A later recording generation".into();
                meta.save_for_project().unwrap();
                project.join(changed)
            } else {
                let target = workspace.join(changed);
                std::fs::write(&target, b"changed raw bytes").unwrap();
                target
            };
            let bytes = std::fs::read(&target).unwrap();
            assert!(RecoveryLock::acquire(&project).is_err());
            assert!(RecoveryManager::find_incomplete(temporary.path()).is_empty());
            assert_eq!(std::fs::read(target).unwrap(), bytes);
            assert!(matches!(
                RecordingMeta::load_for_project(&project)
                    .unwrap()
                    .studio_meta()
                    .unwrap()
                    .status(),
                StudioRecordingStatus::NeedsRemux
            ));
            assert!(!project.join("content/segments").exists());
            assert!(project.join(RECOVERY_PUBLICATION).is_file());
        }
    }

    #[test]
    fn invalid_or_wrong_generation_receipts_cannot_select_a_workspace() {
        for value in [
            "invalid-json",
            "version",
            "generation",
            "project",
            "escape",
            "oversized",
        ] {
            let (_temporary, project, workspace) = publication_fixture();
            interrupt_publication(&project, &workspace, 1);
            let path = project.join(RECOVERY_PUBLICATION);
            let mut receipt: RecoveryPublication =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let bytes = match value {
                "invalid-json" => b"{".to_vec(),
                "oversized" => vec![0; RECOVERY_PUBLICATION_MAX_BYTES as usize + 1],
                _ => {
                    match value {
                        "version" => receipt.version = u32::MAX,
                        "generation" => {
                            receipt.workspace = format!(".recovery-{}", uuid::Uuid::new_v4())
                        }
                        "project" => receipt.project = project.join("other"),
                        "escape" => receipt.workspace = "../outside".into(),
                        _ => unreachable!(),
                    }
                    serde_json::to_vec(&receipt).unwrap()
                }
            };
            std::fs::write(&path, &bytes).unwrap();
            assert!(RecoveryLock::acquire(&project).is_err());
            assert_eq!(std::fs::read(path).unwrap(), bytes);
            assert_eq!(
                std::fs::read(workspace.join("original-segments/raw.m4s")).unwrap(),
                b"original raw"
            );
            assert!(!project.join("content/segments").exists());
        }
    }

    #[test]
    fn legacy_workspaces_without_receipts_are_not_guessed_or_deleted() {
        let (temporary, project, workspace) = scannable_publication_fixture();
        assert_eq!(RecoveryManager::find_incomplete(temporary.path()).len(), 1);
        std::fs::rename(
            project.join("content/segments"),
            workspace.join("original-segments"),
        )
        .unwrap();
        let original_meta = std::fs::read(project.join("recording-meta.json")).unwrap();
        assert!(RecoveryManager::find_incomplete(temporary.path()).is_empty());
        assert_eq!(
            std::fs::read(project.join("recording-meta.json")).unwrap(),
            original_meta
        );
        assert!(workspace.join("original-segments/raw.m4s").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn publication_reconciliation_refuses_symlinked_receipts_and_workspace_entries() {
        use std::os::unix::fs::symlink;
        for target in ["receipt", "workspace", "segments", "metadata", "content"] {
            let (temporary, project, workspace) = publication_fixture();
            interrupt_publication(&project, &workspace, 1);
            let source = match target {
                "receipt" => project.join(RECOVERY_PUBLICATION),
                "workspace" => workspace.clone(),
                "segments" => workspace.join("original-segments"),
                "metadata" => workspace.join("original-recording-meta.json"),
                "content" => project.join("content"),
                _ => unreachable!(),
            };
            let outside = temporary.path().join("outside");
            std::fs::rename(&source, &outside).unwrap();
            symlink(&outside, &source).unwrap();
            assert!(RecoveryLock::acquire(&project).is_err());
            assert!(source.symlink_metadata().unwrap().file_type().is_symlink());
            assert!(outside.exists());
        }
    }

    #[test]
    fn recovery_publication_rolls_back_each_failed_rename() {
        for failure in 1..=4 {
            let (_temporary, project, workspace) = publication_fixture();
            let before = recovery_snapshot(&project).unwrap();
            let mut calls = 0;
            let result = publish_recovery_with(&project, &workspace, |source, destination| {
                calls += 1;
                if calls == failure {
                    return Err(std::io::Error::other("injected publication failure"));
                }
                std::fs::rename(source, destination)
            });
            assert!(result.is_err());
            assert_eq!(recovery_snapshot(&project).unwrap(), before);
            assert_eq!(
                std::fs::read(project.join("recording-meta.json")).unwrap(),
                b"original status"
            );
        }
    }

    #[test]
    fn preparing_reader_retains_recovery_lock_after_source_and_finalizer_drop() {
        let (_temporary, project, workspace) = publication_fixture();
        let mut reader = {
            let lock = Arc::new(RecoveryLock::acquire(&project).unwrap());
            let source =
                RelocatableSource::new_with_owner(project.join("content/segments"), lock.clone())
                    .unwrap();
            let mut reader = source.reader(Path::new("raw.m4s")).unwrap();
            let mut prefix = [0; 4];
            reader.read_exact(&mut prefix).unwrap();
            assert_eq!(&prefix, b"orig");
            publish_recovery_with_source(&project, &workspace, &source).unwrap();
            reader
        };
        assert!(RecoveryLock::acquire(&project).is_err());
        let mut suffix = Vec::new();
        reader.read_to_end(&mut suffix).unwrap();
        assert_eq!(suffix, b"inal raw");
        drop(reader);
        let lock = RecoveryLock::acquire(&project).unwrap();
        drop(lock);
    }

    #[test]
    fn preparing_source_failures_release_recovery_lock_without_retained_readers() {
        let (_temporary, project, _workspace) = publication_fixture();
        let owner = Arc::new(RecoveryLock::acquire(&project).unwrap());
        assert!(RelocatableSource::new_with_owner(project.join("missing"), owner).is_err());
        let owner = Arc::new(RecoveryLock::acquire(&project).unwrap());
        let source =
            RelocatableSource::new_with_owner(project.join("content/segments"), owner).unwrap();
        assert!(source.reader(Path::new("missing.m4s")).is_err());
        drop(source);
        let lock = RecoveryLock::acquire(&project).unwrap();
        drop(lock);
    }

    #[test]
    fn managed_recovery_publication_keeps_readers_on_original_media() {
        let (_temporary, project, workspace) = publication_fixture();
        let source = RelocatableSource::new(project.join("content/segments")).unwrap();
        let mut reader = source.reader(Path::new("raw.m4s")).unwrap();
        let mut prefix = [0; 4];
        reader.read_exact(&mut prefix).unwrap();
        assert_eq!(&prefix, b"orig");
        publish_recovery_with_source(&project, &workspace, &source).unwrap();
        let mut suffix = Vec::new();
        reader.read_to_end(&mut suffix).unwrap();
        assert_eq!(suffix, b"inal raw");
        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original raw");
        let mut reopened = source.reader(Path::new("raw.m4s")).unwrap();
        bytes.clear();
        reopened.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original raw");
        assert_eq!(
            std::fs::read(project.join("content/segments/display.mp4")).unwrap(),
            b"validated output"
        );
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
    }

    #[test]
    fn managed_recovery_readers_survive_every_publication_rollback() {
        for failure in 1..=4 {
            let (_temporary, project, workspace) = publication_fixture();
            let before = recovery_snapshot(&project).unwrap();
            let original = project.join("content/segments");
            let backup = workspace.join("original-segments");
            let source = RelocatableSource::new(original.clone()).unwrap();
            let mut reader = source.reader(Path::new("raw.m4s")).unwrap();
            let mut prefix = [0; 4];
            reader.read_exact(&mut prefix).unwrap();
            let mut calls = 0;
            let result = publish_recovery_with(&project, &workspace, |from, to| {
                calls += 1;
                if calls == failure {
                    return Err(std::io::Error::other(
                        "injected managed publication failure",
                    ));
                }
                rename_recovery_path_with_source(from, to, &original, &backup, &source)
            });
            assert!(result.is_err());
            assert_eq!(recovery_snapshot(&project).unwrap(), before);
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
            let mut suffix = Vec::new();
            reader.read_to_end(&mut suffix).unwrap();
            assert_eq!(suffix, b"inal raw");
            assert!(source.reader(Path::new("raw.m4s")).is_ok());
        }
    }

    #[test]
    fn managed_recovery_rollback_failure_retains_readable_originals() {
        for rollback_failure in 5..=7 {
            let (_temporary, project, workspace) = publication_fixture();
            let original = project.join("content/segments");
            let backup = workspace.join("original-segments");
            let source = RelocatableSource::new(original.clone()).unwrap();
            let mut reader = source.reader(Path::new("raw.m4s")).unwrap();
            let mut prefix = [0; 4];
            reader.read_exact(&mut prefix).unwrap();
            let mut calls = 0;
            let result = publish_recovery_with(&project, &workspace, |from, to| {
                calls += 1;
                if calls == 4 || calls == rollback_failure {
                    return Err(std::io::Error::other("injected managed rollback failure"));
                }
                rename_recovery_path_with_source(from, to, &original, &backup, &source)
            });
            assert!(result.unwrap_err().to_string().contains("rollback failed"));
            assert!(project.join(RECOVERY_PUBLICATION).is_file());
            assert_eq!(
                std::fs::read(backup.join("raw.m4s")).unwrap(),
                b"original raw"
            );
            let mut suffix = Vec::new();
            reader.read_to_end(&mut suffix).unwrap();
            assert_eq!(suffix, b"inal raw");
        }
    }

    #[test]
    fn managed_recovery_refuses_a_different_projects_source() {
        let (_temporary, project, workspace) = publication_fixture();
        let (_other_temporary, other, _other_workspace) = publication_fixture();
        let before = recovery_snapshot(&project).unwrap();
        let other_before = recovery_snapshot(&other).unwrap();
        let source = RelocatableSource::new(other.join("content/segments")).unwrap();
        let mut reader = source.reader(Path::new("raw.m4s")).unwrap();
        assert!(publish_recovery_with_source(&project, &workspace, &source).is_err());
        assert_eq!(recovery_snapshot(&project).unwrap(), before);
        assert_eq!(recovery_snapshot(&other).unwrap(), other_before);
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original raw");
    }

    #[test]
    fn managed_recovery_lock_leaves_pending_publication_for_reader_shutdown() {
        let (_temporary, project, workspace) = publication_fixture();
        let original = project.join("content/segments");
        let backup = workspace.join("original-segments");
        let source = RelocatableSource::new(original.clone()).unwrap();
        let mut reader = source.reader(Path::new("raw.m4s")).unwrap();
        let mut prefix = [0; 4];
        reader.read_exact(&mut prefix).unwrap();
        {
            let _lock = RecoveryLock::acquire(&project).unwrap();
            let mut calls = 0;
            let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                publish_recovery_with(&project, &workspace, |from, to| {
                    rename_recovery_path_with_source(from, to, &original, &backup, &source)?;
                    calls += 1;
                    assert_ne!(calls, 1, "interrupted after managed source relocation");
                    Ok(())
                })
            }));
            assert!(interrupted.is_err());
        }
        let receipt = std::fs::read(project.join(RECOVERY_PUBLICATION)).unwrap();
        assert!(RecoveryLock::acquire_for_preparing_preview(&project).is_err());
        assert_eq!(
            std::fs::read(project.join(RECOVERY_PUBLICATION)).unwrap(),
            receipt
        );
        assert!(!original.exists());
        assert_eq!(
            std::fs::read(backup.join("raw.m4s")).unwrap(),
            b"original raw"
        );
        let mut suffix = Vec::new();
        reader.read_to_end(&mut suffix).unwrap();
        assert_eq!(suffix, b"inal raw");
        drop(reader);
        drop(source);
        let _lock = RecoveryLock::acquire(&project).unwrap();
        assert_eq!(
            std::fs::read(original.join("raw.m4s")).unwrap(),
            b"original raw"
        );
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
    }

    #[test]
    fn recovery_scan_cannot_mark_failed_during_publication_rollback() {
        let (temporary, project, workspace) = publication_fixture();
        let meta = RecordingMeta {
            platform: None,
            project_path: project.clone(),
            pretty_name: "Publication scan race".into(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: Vec::new(),
                    cursors: Cursors::default(),
                    status: Some(StudioRecordingStatus::NeedsRemux),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
        };
        meta.save_for_project().unwrap();
        let before = recovery_snapshot(&project).unwrap();
        let _lock = RecoveryLock::acquire(&project).unwrap();
        let mut calls = 0;
        let result = publish_recovery_with(&project, &workspace, |source, destination| {
            calls += 1;
            if calls == 2 {
                assert!(!project.join("content/segments").exists());
                assert!(RecoveryManager::find_incomplete(temporary.path()).is_empty());
                return Err(std::io::Error::other("injected install failure after scan"));
            }
            std::fs::rename(source, destination)
        });
        assert!(result.is_err());
        assert_eq!(recovery_snapshot(&project).unwrap(), before);
        let meta = RecordingMeta::load_for_project(&project).unwrap();
        assert!(matches!(
            meta.studio_meta().unwrap().status(),
            StudioRecordingStatus::NeedsRemux
        ));
    }

    #[test]
    fn recovery_rollback_failure_retains_original_raw_and_status() {
        let (_temporary, project, workspace) = publication_fixture();
        let mut calls = 0;
        let result = publish_recovery_with(&project, &workspace, |source, destination| {
            calls += 1;
            if calls == 4 || calls == 6 {
                return Err(std::io::Error::other(
                    "injected rename and rollback failure",
                ));
            }
            std::fs::rename(source, destination)
        });
        assert!(result.unwrap_err().to_string().contains("rollback failed"));
        assert_eq!(
            std::fs::read(workspace.join("original-segments/raw.m4s")).unwrap(),
            b"original raw"
        );
        assert_eq!(
            std::fs::read(project.join("recording-meta.json")).unwrap(),
            b"original status"
        );
        assert_eq!(
            std::fs::read(workspace.join("original-recording-meta.json")).unwrap(),
            b"original status"
        );
    }

    #[test]
    fn recovery_publication_commits_metadata_last_and_retains_backup_until_success() {
        let (_temporary, project, workspace) = publication_fixture();
        let mut calls = 0;
        publish_recovery_with(&project, &workspace, |source, destination| {
            calls += 1;
            assert_eq!(
                std::fs::read(project.join("recording-meta.json")).unwrap(),
                b"original status"
            );
            if calls > 1 {
                assert_eq!(
                    std::fs::read(workspace.join("original-segments/raw.m4s")).unwrap(),
                    b"original raw"
                );
            }
            if calls == 4 {
                assert_eq!(destination, project.join("recording-meta.json"));
            }
            std::fs::rename(source, destination)
        })
        .unwrap();
        assert_eq!(calls, 4);
        assert_eq!(
            std::fs::read(project.join("recording-meta.json")).unwrap(),
            b"complete"
        );
        assert!(workspace.join("original-segments/raw.m4s").is_file());
        assert!(project.join("content/segments/display.mp4").is_file());
    }

    #[test]
    fn recovery_copy_refuses_existing_destination_and_preserves_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("raw");
        let destination = dir.path().join("occupied");
        std::fs::write(&source, b"original").unwrap();
        std::fs::write(&destination, b"existing").unwrap();
        for durability in [
            RecoveryCopyDurability::Durable,
            RecoveryCopyDurability::Deferred,
        ] {
            assert!(
                copy_recovery_input_with_durability(&source, &destination, durability).is_err()
            );
            assert_eq!(std::fs::read(&source).unwrap(), b"original");
            assert_eq!(std::fs::read(&destination).unwrap(), b"existing");
        }
    }

    #[test]
    fn recovery_copies_and_snapshots_skip_apple_double_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let segment = project.join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        std::fs::write(segment.join("display.mp4"), b"media").unwrap();
        let before = recovery_snapshot(&project).unwrap();

        let apple_double = b"\x00\x05\x16\x07";
        std::fs::write(segment.join("._display.mp4"), apple_double).unwrap();
        std::fs::write(project.join("content/segments/._segment-0"), apple_double).unwrap();
        assert_eq!(recovery_snapshot(&project).unwrap(), before);

        let staged = dir.path().join("staged");
        copy_recovery_input(&project.join("content"), &staged).unwrap();
        assert_eq!(
            std::fs::read(staged.join("segments/segment-0/display.mp4")).unwrap(),
            b"media"
        );
        for companion in ["segments/segment-0/._display.mp4", "segments/._segment-0"] {
            assert_ne!(
                std::fs::read(staged.join(companion)).ok().as_deref(),
                Some(&apple_double[..])
            );
        }
    }

    #[test]
    fn recovery_lock_refuses_concurrent_attempt_without_touching_first_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = RecoveryLock::acquire(dir.path()).unwrap();
        assert!(RecoveryLock::acquire(dir.path()).is_err());
        assert!(dir.path().join(".recovery.lock").exists());
        drop(lock);
        assert!(dir.path().join(".recovery.lock").exists());
        let reacquired = RecoveryLock::acquire(dir.path()).unwrap();
        drop(reacquired);
    }

    #[cfg(unix)]
    #[test]
    fn recovery_lock_release_does_not_wait_for_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let lock = RecoveryLock::acquire(dir.path()).unwrap();
        let inherited = lock._file.as_ref().unwrap().try_clone().unwrap();
        assert!(RecoveryLock::acquire(dir.path()).is_err());
        drop(lock);
        let reacquired = RecoveryLock::acquire(dir.path()).unwrap();
        drop(inherited);
        assert!(RecoveryLock::acquire(dir.path()).is_err());
        drop(reacquired);
        assert!(RecoveryLock::acquire(dir.path()).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn recovery_lock_inherited_guard_drop_does_not_unlock_parent() {
        fn reap_child(pid: libc::pid_t) -> std::io::Result<Option<i32>> {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let mut status = 0;
                match unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } {
                    waited if waited == pid => return Ok(Some(status)),
                    -1 => {
                        let error = std::io::Error::last_os_error();
                        if error.kind() != std::io::ErrorKind::Interrupted {
                            return Err(error);
                        }
                    }
                    _ => {}
                }
                if std::time::Instant::now() >= deadline {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let lock = RecoveryLock::acquire(dir.path()).unwrap();
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // Only async-signal-safe operations may run in a child forked from the test harness.
            drop(lock);
            unsafe { libc::_exit(0) };
        }
        assert!(pid >= 0, "fork failed: {}", std::io::Error::last_os_error());
        let status = match reap_child(pid).unwrap() {
            Some(status) => status,
            None => {
                let killed = unsafe { libc::kill(pid, libc::SIGKILL) };
                let reaped = reap_child(pid);
                panic!("Forked lock probe timed out: kill={killed}, reap={reaped:?}");
            }
        };
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 0);
        assert!(RecoveryLock::acquire(dir.path()).is_err());
        drop(lock);
        assert!(RecoveryLock::acquire(dir.path()).is_ok());
    }

    #[test]
    fn recovery_manifest_paths_cannot_escape_the_track_directory() {
        let dir = Path::new("content/segments/segment-0/display");
        for name in [
            "",
            "../original.mp4",
            "/outside.mp4",
            "nested/../../outside.mp4",
        ] {
            assert!(recovery_child_path(dir, name).is_none());
        }
        assert_eq!(
            recovery_child_path(dir, "segment_0.m4s"),
            Some(dir.join("segment_0.m4s"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovery_rejects_symlinks_and_creates_private_workspace() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, b"outside").unwrap();
        let project = dir.path().join("project");
        create_private_recovery_dir(&project).unwrap();
        assert_eq!(
            std::fs::metadata(&project).unwrap().permissions().mode() & 0o777,
            0o700
        );
        symlink(&outside, project.join("content")).unwrap();
        assert!(recovery_snapshot(&project).is_err());
        assert!(copy_recovery_input(&project.join("content"), &project.join("copy")).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    }

    fn large_recovery_project() -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let fragments = dir.path().join("content/segments/segment-0/display");
        std::fs::create_dir_all(&fragments).unwrap();
        std::fs::write(dir.path().join("recording-meta.json"), b"{}").unwrap();
        let mut seed = 0x9e37_79b9_u32;
        let files = (0..24)
            .map(|index| {
                let bytes: Vec<u8> = (0..2 * 1024 * 1024)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        seed as u8
                    })
                    .collect();
                let path = fragments.join(format!("segment_{index:03}.m4s"));
                std::fs::write(&path, bytes).unwrap();
                path
            })
            .collect();
        (dir, files)
    }

    #[test]
    fn parallel_recovery_snapshot_matches_sequential_fingerprints() {
        let (dir, fragments) = large_recovery_project();
        let snapshot = recovery_snapshot(dir.path()).unwrap();

        let mut files = fragments.clone();
        files.push(dir.path().join("recording-meta.json"));
        let mut sequential = files
            .iter()
            .map(|path| recovery_file_entry(dir.path(), path).unwrap())
            .collect::<Vec<_>>();
        let mut parallel = fingerprint_recovery_files_parallel(dir.path(), &files, 4).unwrap();
        sequential.sort_by(|a, b| a.0.cmp(&b.0));
        parallel.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(parallel, sequential);
        for (path, entry) in &sequential {
            assert_eq!(snapshot.get(path), Some(&Some(entry.clone())));
        }
        for fragment in &fragments {
            let relative = fragment.strip_prefix(dir.path()).unwrap();
            assert!(matches!(
                snapshot.get(relative),
                Some(Some(RecoverySnapshotEntry::Media(stamp)))
                    if stamp.len == 2 * 1024 * 1024
            ));
        }
        assert_eq!(snapshot.get(Path::new("content/segments")), Some(&None));
        assert_eq!(snapshot.len(), sequential.len() + 4);

        let last = fragments.last().unwrap();
        let mut bytes = std::fs::read(last).unwrap();
        bytes[1024] ^= 1;
        std::fs::write(last, bytes).unwrap();
        assert_ne!(recovery_snapshot(dir.path()).unwrap(), snapshot);
    }

    #[test]
    fn parallel_recovery_hashing_reports_unreadable_inputs() {
        let (dir, mut fragments) = large_recovery_project();
        fragments.insert(12, dir.path().join("content/missing.m4s"));
        assert!(fingerprint_recovery_files_parallel(dir.path(), &fragments, 4).is_err());
        assert!(fingerprint_recovery_files_parallel(dir.path(), &fragments, 1).is_err());
    }

    #[test]
    fn recovery_declared_complete_missing_or_corrupt_fragment_is_not_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("manifest.json");
        std::fs::write(
            &manifest,
            br#"{"fragments":[{"path":"missing.mp4","is_complete":true,"file_size":10}]}"#,
        )
        .unwrap();
        assert!(validate_recovery_manifests(dir.path(), true).is_err());
        std::fs::write(dir.path().join("missing.mp4"), b"short").unwrap();
        assert!(validate_recovery_manifests(dir.path(), true).is_err());
        std::fs::write(
            &manifest,
            br#"{"init_segment":"../outside.mp4","fragments":[]}"#,
        )
        .unwrap();
        assert!(validate_recovery_manifests(dir.path(), true).is_err());
    }

    #[test]
    fn recovery_source_snapshot_detects_bytes_and_whole_segment_changes() {
        let (_temporary, project, _workspace) = publication_fixture();
        let before = recovery_snapshot(&project).unwrap();
        let raw = project.join("content/segments/raw.m4s");
        let modified = std::fs::metadata(&raw).unwrap().modified().unwrap();
        std::fs::write(&raw, b"modified raw").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&raw)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(
            std::fs::metadata(&raw).unwrap().modified().unwrap(),
            modified
        );
        assert_ne!(recovery_snapshot(&project).unwrap(), before);
        std::fs::write(project.join("content/segments/raw.m4s"), b"original raw").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&raw)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(recovery_snapshot(&project).unwrap(), before);
        std::fs::create_dir(project.join("content/segments/segment-1")).unwrap();
        assert_ne!(recovery_snapshot(&project).unwrap(), before);
    }

    #[test]
    fn large_recovery_snapshots_preserve_exact_bytes_and_directory_entries() {
        use std::io::{Seek, SeekFrom, Write};

        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        std::fs::create_dir_all(project.join("content/nested/empty")).unwrap();
        let first = vec![0x25; 16 * 1024 * 1024 + 1];
        let second = vec![0x82; first.len()];
        std::fs::write(project.join("content/first.bin"), &first).unwrap();
        std::fs::write(project.join("content/nested/second.bin"), &second).unwrap();
        std::fs::write(project.join("recording-meta.json"), b"metadata").unwrap();
        std::fs::write(project.join("excluded"), b"not a recovery input").unwrap();

        let expected = recovery_snapshot(project).unwrap();
        for path in ["content", "content/nested", "content/nested/empty"] {
            assert_eq!(expected.get(Path::new(path)), Some(&None));
        }
        assert_eq!(
            expected.get(Path::new("recording-meta.json")),
            Some(&Some(RecoverySnapshotEntry::ContentHash(
                *blake3::hash(b"metadata").as_bytes()
            )))
        );
        for path in ["content/first.bin", "content/nested/second.bin"] {
            assert!(matches!(
                expected.get(Path::new(path)),
                Some(Some(RecoverySnapshotEntry::Media(stamp)))
                    if stamp.len == 16 * 1024 * 1024 + 1
            ));
        }

        let path = project.join("content/nested/second.bin");
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[0x83]).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_ne!(recovery_snapshot(project).unwrap(), expected);
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[0x82]).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        drop(file);
        assert_eq!(recovery_snapshot(project).unwrap(), expected);
        std::fs::remove_dir(project.join("content/nested/empty")).unwrap();
        assert_ne!(recovery_snapshot(project).unwrap(), expected);
    }
    #[test]
    fn recovery_lock_child_probe() {
        let Some(path) = std::env::var_os("CAP_RECOVERY_LOCK_CHILD") else {
            return;
        };
        let project = PathBuf::from(path);
        let _lock = RecoveryLock::acquire(&project).unwrap();
        std::fs::write(project.join("child-ready"), b"ready").unwrap();
        std::thread::sleep(Duration::from_secs(10));
    }

    #[test]
    fn recovery_kernel_lock_releases_after_child_process_death() {
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let mut child = Child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "recovery::transactional_recovery_tests::recovery_lock_child_probe",
                    "--nocapture",
                ])
                .env("CAP_RECOVERY_LOCK_CHILD", directory.path())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !directory.path().join("child-ready").exists() && std::time::Instant::now() < deadline
        {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "lock probe exited before acquisition"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(directory.path().join("child-ready").exists());
        assert!(RecoveryLock::acquire(directory.path()).is_err());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let recovered = RecoveryLock::acquire(directory.path()).unwrap();
        drop(recovered);
        assert_eq!(
            std::fs::read(directory.path().join(".recovery.lock")).unwrap(),
            b""
        );
    }
}

#[cfg(test)]
mod preparing_canonical_probe;

#[cfg(test)]
mod needs_remux_tests;

#[cfg(test)]
mod timed_fragment_tests {
    use super::*;

    fn boxed(kind: &[u8; 4], values: &[u32]) -> Vec<u8> {
        let mut bytes = (8 + values.len() as u32 * 4).to_be_bytes().to_vec();
        bytes.extend(kind);
        bytes.extend(values.iter().flat_map(|value| value.to_be_bytes()));
        bytes
    }

    fn container(kind: &[u8; 4], children: &[Vec<u8>]) -> Vec<u8> {
        let payload = children.concat();
        let mut bytes = (8 + payload.len() as u32).to_be_bytes().to_vec();
        bytes.extend(kind);
        bytes.extend(payload);
        bytes
    }

    fn fixture(directory: &Path) -> (PathBuf, Vec<u8>) {
        let track = container(
            b"trak",
            &[
                boxed(b"tkhd", &[0, 0, 0, 1]),
                container(b"mdia", &[boxed(b"mdhd", &[0, 0, 0, 30])]),
            ],
        );
        let defaults = container(b"mvex", &[boxed(b"trex", &[0, 1, 1, 1, 4, 0])]);
        std::fs::write(
            directory.join("init.mp4"),
            container(b"moov", &[track, defaults]),
        )
        .unwrap();
        let moof = container(
            b"moof",
            &[container(
                b"traf",
                &[
                    boxed(b"tfhd", &[0x20000, 1]),
                    boxed(b"tfdt", &[0, 0]),
                    boxed(b"trun", &[1, 60, 76]),
                ],
            )],
        );
        assert_eq!(moof.len(), 68);
        let mut complete = moof;
        complete.extend(boxed(b"mdat", &[42; 60]));
        let path = directory.join("segment_001.m4s.tmp");
        let mut partial = complete.clone();
        partial.extend(boxed(b"moof", &[0; 10]));
        partial.extend(&boxed(b"mdat", &[0; 60])[..24]);
        std::fs::write(&path, partial).unwrap();
        (path, complete)
    }

    #[test]
    fn discovers_pending_prefix_without_mutating_source() {
        let directory = tempfile::tempdir().unwrap();
        let (source, _) = fixture(directory.path());
        let before = recovery_snapshot(directory.path()).unwrap();
        let info = RecoveryManager::find_studio_fragments_with_init(directory.path());
        assert_eq!(info.fragments, [source]);
        assert_eq!(recovery_snapshot(directory.path()).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_pending_fragment_stays_listed_for_a_retry() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let (source, _) = fixture(directory.path());
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&source).is_ok() {
            // Permissions do not apply (running as root).
            return;
        }
        let info = RecoveryManager::find_studio_fragments_with_init(directory.path());
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(info.fragments, [source]);
    }

    #[test]
    fn studio_recovery_keeps_complete_prefix_and_original_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let (source, complete) = fixture(directory.path());
        let original = std::fs::read(&source).unwrap();
        let marker = directory.path().join("segment_001.m4s.tmp.corrupt");
        std::fs::write(&marker, "truncated_fragment").unwrap();
        RecoveryManager::rescue_pending_tmp_fragments(directory.path(), None, true);
        let output = directory.path().join("segment_001.m4s");
        assert_eq!(std::fs::read(&output).unwrap(), complete);
        assert_eq!(std::fs::read(&source).unwrap(), original);
        RecoveryManager::rescue_pending_tmp_fragments(directory.path(), None, true);
        assert_eq!(std::fs::read(&output).unwrap(), complete);
        assert_eq!(
            RecoveryManager::find_studio_fragments_with_init(directory.path()).fragments,
            [output]
        );
    }

    #[test]
    fn instant_recovery_keeps_existing_partial_tail_policy() {
        let directory = tempfile::tempdir().unwrap();
        let (source, _) = fixture(directory.path());
        let original = std::fs::read(&source).unwrap();
        RecoveryManager::rescue_pending_tmp_fragments(directory.path(), None, false);
        assert!(!directory.path().join("segment_001.m4s").exists());
        assert_eq!(std::fs::read(source).unwrap(), original);
    }

    #[test]
    fn failed_prefix_copy_does_not_quarantine_valid_media() {
        let directory = tempfile::tempdir().unwrap();
        let (source, complete) = fixture(directory.path());
        let original = std::fs::read(&source).unwrap();
        RecoveryManager::rescue_pending_tmp_fragments_with_copy(
            directory.path(),
            None,
            true,
            |_, _, _| Err(std::io::Error::other("injected storage failure")),
        );
        assert!(
            !directory
                .path()
                .join("segment_001.m4s.tmp.corrupt")
                .exists()
        );
        assert!(!directory.path().join("segment_001.m4s").exists());
        assert_eq!(std::fs::read(&source).unwrap(), original);
        RecoveryManager::rescue_pending_tmp_fragments(directory.path(), None, true);
        assert_eq!(
            std::fs::read(directory.path().join("segment_001.m4s")).unwrap(),
            complete
        );
    }

    #[test]
    fn prefix_copy_never_overwrites_an_existing_destination() {
        let directory = tempfile::tempdir().unwrap();
        let (source, complete) = fixture(directory.path());
        let output = directory.path().join("segment_001.m4s");
        std::fs::write(&output, b"existing").unwrap();
        assert!(
            RecoveryManager::copy_recovered_prefix(&source, &output, complete.len() as u64)
                .is_err()
        );
        assert_eq!(std::fs::read(output).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 3);
    }
}
