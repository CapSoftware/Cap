use super::*;
use crate::{
    markers::{RecordedMarker, RecordingMarkers, rewrite_recorded_markers},
    recovery::{
        RecordingLockHolder, RecoveryManager, audio_has_no_frames, is_apple_double,
        validate_recovery_paths,
    },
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

    /// Markers the take has, counting one the host that died may have saved
    /// without confirming it.
    pub fn marker_count(&self) -> usize {
        self.markers.count()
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
        indexes.into_iter().eq(0..count),
        "Missing recording segment"
    );
    Ok(count)
}

/// Whether a segment holds any screen fragment recovery could use.
fn holds_screen_media(segment: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(segment) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        if is_apple_double(&name) {
            return false;
        }
        let path = entry.path();
        if path.is_dir() {
            return holds_screen_media(&path);
        }
        let name = name.to_string_lossy();
        (name.ends_with(".m4s") || name.ends_with(".m4s.tmp"))
            && entry.metadata().is_ok_and(|meta| meta.len() > 0)
    })
}

/// A host that died while it opened a segment (on resume, or as a continued
/// take began) can leave that last segment with nothing recovery can use. Move
/// it aside the way an empty segment is, so the segments before it still save.
/// Earlier segments are never touched.
fn set_aside_unrecoverable_tail(project: &Path) -> Result<()> {
    let count = segment_count(project)?;
    let Some(last) = count.checked_sub(1) else {
        return Ok(());
    };
    let content = project.join("content");
    let unrecoverable = if last == 0 {
        // No screen fragment at all, or only pieces recovery cannot use (a
        // torn fragment the writer never finished): nothing to keep. The meta
        // is an interrupted Studio take here, so recovery finding nothing
        // means nothing in it can be saved.
        !holds_screen_media(&content.join("segments/segment-0"))
            || RecoveryManager::find_incomplete_single(project).is_none_or(|incomplete| {
                !incomplete
                    .recoverable_segments
                    .iter()
                    .any(|segment| segment.index == 0)
            })
    } else {
        RecoveryManager::find_incomplete_single(project).is_some_and(|incomplete| {
            incomplete
                .recoverable_segments
                .iter()
                .map(|segment| segment.index)
                .eq(0..last)
        })
    };
    if !unrecoverable {
        return set_aside_soundless_audio(&content, last);
    }
    let target = free_aside_name(&content, &format!("segment-{last}"))?;
    std::fs::rename(content.join(format!("segments/segment-{last}")), &target)?;
    // Its markers move to the end of the segment before, like the markers of
    // an empty segment. The count stays, since the controls track it.
    if let Some(before) = last.checked_sub(1) {
        rewrite_recorded_markers(project, |markers| {
            for marker in markers.iter_mut().filter(|marker| marker.segment == last) {
                *marker = RecordedMarker {
                    segment: before,
                    offset: None,
                };
            }
        })?;
    }
    tracing::warn!(
        segment = last,
        "A recording host stopped while it opened this segment; set it aside and kept the rest of the recording"
    );
    Ok(())
}

/// A host that died right after it opened an audio file leaves a header with
/// no samples, which would fail the whole save. Set such a file aside; the
/// segment keeps its picture and the other tracks.
fn set_aside_soundless_audio(content: &Path, last: u32) -> Result<()> {
    let segment = content.join(format!("segments/segment-{last}"));
    for name in ["system_audio", "audio-input"] {
        for extension in ["m4a", "ogg", "mp3"] {
            let file = segment.join(format!("{name}.{extension}"));
            if !file.is_file() || !audio_has_no_frames(&file) {
                continue;
            }
            let target = free_aside_name(content, &format!("segment-{last}-{name}.{extension}"))?;
            std::fs::rename(&file, &target)?;
            tracing::warn!(
                segment = last,
                track = name,
                "A recording host stopped before this audio track had any sound; set it aside"
            );
        }
    }
    Ok(())
}

fn free_aside_name(content: &Path, stem: &str) -> Result<PathBuf> {
    let aside = content.join("empty-segments");
    std::fs::create_dir_all(&aside)?;
    (0..)
        .map(|n| aside.join(format!("{stem}-unfinished-{n}")))
        .find(|path| !path.exists())
        .context("No name for the unfinished track")
}

/// Saves a take whose current host recorded nothing (it took over while the
/// take was paused or stopping): every segment came from earlier hosts. A take
/// an earlier host already saved comes back as it is, so the caller still
/// applies the project defaults that host may not have reached.
pub fn recover_held(project: &Path) -> Result<CompletedRecording> {
    let _lock = RecordingLockHolder::exclusive(project)?;
    let meta = RecordingMeta::load_for_project(project).map_err(|error| anyhow!("{error:?}"))?;
    if let Some(studio) = meta.studio_meta()
        && matches!(studio, StudioRecordingMeta::MultipleSegments { inner }
            if matches!(inner.status, Some(StudioRecordingStatus::Complete)))
    {
        return Ok(CompletedRecording {
            project_path: project.to_owned(),
            meta: studio.clone(),
            cursor_data: Default::default(),
            clean_stopped: None,
            screen_frames: None,
            screen_stopped_updating_at: None,
        });
    }
    validate_recovery_paths(project)?;
    set_aside_unrecoverable_tail(project)?;
    let count = segment_count(project)?;
    ensure!(count > 0, "Nothing was recorded");
    recover_continued(project, count)
}

/// How many markers a held take has: the count the controls know, or one
/// more when the host that died had saved a marker it never confirmed.
pub fn held_marker_count(project: &Path, known: usize) -> usize {
    let saved = crate::markers::read_recorded_markers(project).len();
    if saved == known + 1 { saved } else { known }
}

/// A marker pressed while a held host has the take: it belongs at the end of
/// the last recorded segment, like any marker pressed while paused.
pub fn add_held_marker(project: &Path) -> Result<usize> {
    let last = segment_count(project)?
        .checked_sub(1)
        .context("Nothing was recorded")?;
    rewrite_recorded_markers(project, |markers| {
        markers.push(RecordedMarker {
            segment: last,
            offset: None,
        })
    })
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
        std::fs::create_dir_all(project.join("content/segments/segment-0/display")).unwrap();
        std::fs::write(
            project.join("content/segments/segment-0/display/segment_0.m4s"),
            b"fragment",
        )
        .unwrap();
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
    fn restart_keeps_cursors_and_markers_and_moves_a_torn_first_segment_aside() {
        let root = project();
        let path = root.path();
        let original = path.join("content/segments/segment-0/display/segment_0.m4s");
        std::fs::write(&original, b"original").unwrap();
        std::fs::write(path.join("content/cursors/cursor_7.png"), b"cursor").unwrap();
        std::fs::write(
            path.join("content/markers.json"),
            br#"{"markers":[{"segment":0,"offset":0.5}]}"#,
        )
        .unwrap();
        assert!(Continuation::reserve(path, 2).is_err());
        let next = Continuation::reserve(path, 1).unwrap();
        // The fixture's fragment is not media recovery can use.
        assert_eq!(next.index, 0);
        assert_eq!(next.cursor, 8);
        assert_eq!(next.markers.count(), 1);
        assert!(Continuation::reserve(path, 1).is_err());
        assert!(!path.join("content/segments/segment-1").exists());
        assert_eq!(
            std::fs::read(
                path.join(
                    "content/empty-segments/segment-0-unfinished-0/display/segment_0.m4s"
                )
            )
            .unwrap(),
            b"original"
        );
    }

    #[test]
    fn a_marker_the_dying_host_saved_is_kept_and_counted() {
        let root = project();
        let path = root.path();
        std::fs::write(
            path.join("content/markers.json"),
            br#"{"markers":[{"segment":0,"offset":0.5},{"segment":0,"offset":0.9}]}"#,
        )
        .unwrap();
        assert_eq!(held_marker_count(path, 1), 2);
        assert_eq!(held_marker_count(path, 2), 2);
        assert_eq!(held_marker_count(path, 0), 0);
        let next = Continuation::reserve(path, 1).unwrap();
        assert_eq!(next.marker_count(), 2);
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
        std::fs::write(
            path.join("content/segments/segment-0/display/._segment_0.m4s"),
            b"xattr",
        )
        .unwrap();
        let next = Continuation::reserve(path, 0).unwrap();
        assert_eq!(next.index, 0);
        assert!(path.join("content/segments/._segment-0").exists());
    }

    #[test]
    fn a_first_segment_without_screen_media_is_set_aside_and_reused() {
        let root = project();
        let path = root.path();
        let first = path.join("content/segments/segment-0");
        std::fs::remove_file(first.join("display/segment_0.m4s")).unwrap();
        std::fs::write(first.join("display/init.mp4"), b"init").unwrap();
        std::fs::write(
            path.join("content/markers.json"),
            br#"{"markers":[{"segment":0,"offset":0.1}]}"#,
        )
        .unwrap();
        let next = Continuation::reserve(path, 1).unwrap();
        assert_eq!(next.index, 0);
        assert_eq!(next.markers.count(), 1);
        assert!(first.is_dir() && !first.join("display").exists());
        assert_eq!(
            std::fs::read(
                path.join("content/empty-segments/segment-0-unfinished-0/display/init.mp4")
            )
            .unwrap(),
            b"init"
        );
    }

    #[test]
    fn a_held_save_of_an_already_saved_take_succeeds_and_one_with_nothing_fails() {
        let root = project();
        let path = root.path();
        let mut meta = RecordingMeta::load_for_project(path).unwrap();
        if let RecordingMetaInner::Studio(studio) = &mut meta.inner
            && let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut()
        {
            inner.status = Some(StudioRecordingStatus::Complete);
        }
        meta.save_for_project().unwrap();
        let saved = recover_held(path).unwrap();
        assert_eq!(saved.project_path, path);
        assert!(matches!(saved.meta.status(), StudioRecordingStatus::Complete));

        let empty = project();
        let path = empty.path();
        std::fs::remove_file(path.join("content/segments/segment-0/display/segment_0.m4s"))
            .unwrap();
        let Err(error) = recover_held(path) else {
            panic!("an empty held take must not save");
        };
        let error = error.to_string();
        assert!(error.contains("Nothing was recorded"), "{error}");
        assert!(
            path.join("content/empty-segments/segment-0-unfinished-0")
                .is_dir()
        );
    }

    #[test]
    fn an_audio_file_without_sound_in_the_last_segment_is_set_aside() {
        let root = project();
        let path = root.path();
        // A second segment, so the check reaches the audio of the last one.
        let segment = path.join("content/segments/segment-1");
        std::fs::create_dir_all(&segment).unwrap();
        // A header the decoder cannot read is not "no sound", so it stays.
        std::fs::write(segment.join("system_audio.m4a"), b"not audio").unwrap();
        set_aside_unrecoverable_tail(path).unwrap();
        assert!(segment.join("system_audio.m4a").is_file());
    }

    #[test]
    fn a_marker_on_a_held_take_goes_to_the_end_of_the_last_segment() {
        let root = project();
        let path = root.path();
        std::fs::create_dir_all(path.join("content/segments/segment-1/display")).unwrap();
        assert_eq!(add_held_marker(path).unwrap(), 1);
        assert_eq!(
            crate::markers::read_recorded_markers(path),
            vec![RecordedMarker {
                segment: 1,
                offset: None
            }]
        );
    }
}
