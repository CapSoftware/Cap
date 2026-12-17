use super::*;
use crate::{
    markers::RecordingMarkers,
    recovery::{RecordingLockHolder, RecoveryManager, is_apple_double, validate_recovery_paths},
    studio_recording::CompletedRecording,
};
use cap_project::{RecordingMeta, StudioRecordingMeta, StudioRecordingStatus};
use std::path::Path;

pub struct Continuation {
    pub(crate) lock: RecordingLockHolder,
    pub(crate) index: u32,
    pub(crate) cursor: u32,
    pub(crate) markers: RecordingMarkers,
    project: PathBuf,
}

impl Continuation {
    pub fn reserve(project: &Path, expected_markers: usize) -> Result<Self> {
        let lock = RecordingLockHolder::exclusive(project)?;
        validate_recovery_paths(project)?;
        let meta =
            RecordingMeta::load_for_project(project).map_err(|error| anyhow!("{error:?}"))?;
        ensure!(
            matches!(meta.studio_meta(), Some(StudioRecordingMeta::MultipleSegments { inner })
                if !inner.audio_only && inner.segments.is_empty()
                    && matches!(inner.status, Some(StudioRecordingStatus::InProgress))),
            "Only an interrupted Studio take can continue"
        );
        ensure!(
            !project.join("project-config.json").try_exists()?,
            "Project has an edit"
        );
        let content = project.join("content");
        let segments = content.join("segments");
        set_aside_unrecoverable_tail(project)?;
        let index = segment_count(project)?;
        let mut cursor = 0;
        for entry in std::fs::read_dir(content.join("cursors"))? {
            let name = entry?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("cursor_"))
                .and_then(|s| s.strip_suffix(".png"))
            {
                cursor = cursor.max(
                    id.parse::<u32>()?
                        .checked_add(1)
                        .context("Cursor id overflow")?,
                );
            }
        }
        let markers = RecordingMarkers::continue_from(project, expected_markers)?;
        std::fs::create_dir(segments.join(format!("segment-{index}")))?;
        Ok(Self {
            lock,
            index,
            cursor,
            markers,
            project: project.to_owned(),
        })
    }

    pub fn next_segment(&self, project: &Path) -> Result<u32> {
        ensure!(project == self.project, "Recording project changed");
        Ok(self.index)
    }
}

/// The number of recorded segments, which must be `segment-0` up to it.
/// AppleDouble files (`._*`, written by macOS on exFAT and SMB volumes) are
/// filesystem bookkeeping and do not count.
fn segment_count(project: &Path) -> Result<u32> {
    let mut indexes = Vec::new();
    for entry in std::fs::read_dir(project.join("content/segments"))? {
        let entry = entry?;
        if is_apple_double(&entry.file_name()) {
            continue;
        }
        ensure!(
            entry.file_type()?.is_dir(),
            "Unexpected file among recording segments"
        );
        let name = entry.file_name();
        let index = name
            .to_str()
            .and_then(|s| s.strip_prefix("segment-"))
            .context("Unknown recording segment")?
            .parse::<u32>()?;
        ensure!(
            name == std::ffi::OsStr::new(&format!("segment-{index}")),
            "Noncanonical recording segment"
        );
        indexes.push(index);
    }
    indexes.sort_unstable();
    let count = u32::try_from(indexes.len())?;
    ensure!(
        count > 0 && indexes.into_iter().eq(0..count),
        "Missing recording segment"
    );
    Ok(count)
}

/// A host that died while it opened a segment (on resume, or as a continued
/// take began) can leave that last segment with nothing recovery can use. Move
/// it aside the way an empty segment is, so the segments before it still save.
/// Earlier segments are never touched.
fn set_aside_unrecoverable_tail(project: &Path) -> Result<()> {
    let count = segment_count(project)?;
    if count < 2 {
        return Ok(());
    }
    let last = count - 1;
    let Some(incomplete) = RecoveryManager::find_incomplete_single(project) else {
        return Ok(());
    };
    if !incomplete
        .recoverable_segments
        .iter()
        .map(|segment| segment.index)
        .eq(0..last)
    {
        return Ok(());
    }
    let content = project.join("content");
    let aside = content.join("empty-segments");
    std::fs::create_dir_all(&aside)?;
    let target = (0..)
        .map(|n| aside.join(format!("segment-{last}-unfinished-{n}")))
        .find(|path| !path.exists())
        .context("No name for the unfinished segment")?;
    std::fs::rename(content.join(format!("segments/segment-{last}")), &target)?;
    tracing::warn!(
        segment = last,
        "A recording host stopped while it opened this segment; leaving it out and keeping the rest of the recording"
    );
    Ok(())
}

/// Saves a take whose current host recorded nothing (it took over while the
/// take was paused or stopping): every segment came from earlier hosts.
pub fn recover_held(project: &Path) -> Result<CompletedRecording> {
    let _lock = RecordingLockHolder::exclusive(project)?;
    validate_recovery_paths(project)?;
    set_aside_unrecoverable_tail(project)?;
    recover_continued(project, segment_count(project)?)
}

pub fn recover_continued(project: &Path, expected: u32) -> Result<CompletedRecording> {
    use cap_utils::disk_space::{FinalizationKind, recording_storage};
    match recording_storage(project, FinalizationKind::Studio) {
        Ok(storage) => ensure!(
            storage.can_finalize(),
            "Insufficient storage to save the continued recording. Original files retained."
        ),
        Err(error) => {
            tracing::warn!(%error, "Could not check storage before saving the continued recording")
        }
    }
    let incomplete = RecoveryManager::find_incomplete_single(project)
        .context("Missing interrupted recording")?;
    ensure!(
        incomplete
            .recoverable_segments
            .iter()
            .map(|segment| segment.index)
            .eq(0..expected),
        "A recording segment could not be recovered. Original files retained."
    );
    let recovered = RecoveryManager::recover(&incomplete)?;
    ensure!(
        matches!(&recovered.meta, StudioRecordingMeta::MultipleSegments { inner }
            if inner.segments.len() == expected as usize && matches!(inner.status, Some(StudioRecordingStatus::Complete))),
        "Incomplete Studio recovery"
    );
    Ok(CompletedRecording {
        project_path: recovered.project_path,
        meta: recovered.meta,
        cursor_data: Default::default(),
        clean_stopped: None,
        screen_frames: None,
        screen_stopped_updating_at: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{MultipleSegments, RecordingMetaInner};

    fn project() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        std::fs::create_dir_all(project.join("content/segments/segment-0")).unwrap();
        std::fs::create_dir(project.join("content/cursors")).unwrap();
        RecordingMeta {
            project_path: project.to_owned(),
            platform: None,
            pretty_name: "Interrupted".into(),
            sharing: None,
            upload: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: Vec::new(),
                    cursors: Default::default(),
                    status: Some(StudioRecordingStatus::InProgress),
                    cursor_shape_version: cap_project::CURSOR_SHAPE_VERSION,
                    audio_only: false,
                    blank: false,
                },
            })),
        }
        .save_for_project()
        .unwrap();
        temp
    }

    #[test]
    fn restart_preserves_existing_segments_cursors_and_markers() {
        let root = project();
        let path = root.path();
        let original = path.join("content/segments/segment-0/display");
        std::fs::write(&original, b"original").unwrap();
        std::fs::write(path.join("content/cursors/cursor_7.png"), b"cursor").unwrap();
        std::fs::write(
            path.join("content/markers.json"),
            br#"{"markers":[{"segment":0,"offset":0.5}]}"#,
        )
        .unwrap();
        assert!(Continuation::reserve(path, 0).is_err());
        let next = Continuation::reserve(path, 1).unwrap();
        assert_eq!(next.index, 1);
        assert_eq!(next.cursor, 8);
        assert_eq!(next.markers.count(), 1);
        assert!(Continuation::reserve(path, 1).is_err());
        assert!(!path.join("content/segments/segment-2").exists());
        assert_eq!(std::fs::read(original).unwrap(), b"original");
    }

    #[test]
    fn restart_rejects_gaps_edits_and_changed_paths() {
        let root = project();
        let path = root.path();
        let invalid = path.join("content/segments/segment-2");
        std::fs::create_dir(&invalid).unwrap();
        assert!(Continuation::reserve(path, 0).is_err());
        std::fs::remove_dir(invalid).unwrap();
        std::fs::write(path.join("project-config.json"), b"{}").unwrap();
        assert!(Continuation::reserve(path, 0).is_err());
        assert!(!path.join("content/segments/segment-1").exists());
        let other = project();
        let next = Continuation::reserve(other.path(), 0).unwrap();
        assert!(next.next_segment(path).is_err());
    }

    #[test]
    fn apple_double_files_are_not_segments() {
        let root = project();
        let path = root.path();
        std::fs::write(path.join("content/segments/._segment-0"), b"xattr").unwrap();
        let next = Continuation::reserve(path, 0).unwrap();
        assert_eq!(next.index, 1);
        assert!(path.join("content/segments/._segment-0").exists());
    }
}
