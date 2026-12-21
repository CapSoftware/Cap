//! Studio recordings left `NeedsRemux` (the remux after stop never ran or did
//! not finish), at the fragment counts real recordings reach, and every way a
//! recovery publication can be cut short. Issue #4135.

use super::*;
use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
use std::fs;

const DISPLAY: &str = "content/segments/segment-0/display";

fn encode_display(display: &Path, fragments: usize) {
    encode_display_from(display, fragments, 0);
}

/// Encodes fragments whose first frame is `first_second` into the recording,
/// the way a respawned muxer continues the timeline.
fn encode_display_from(display: &Path, fragments: usize, first_second: u64) {
    ffmpeg::init().unwrap();
    let mut encoder = SegmentedVideoEncoder::init(
        display.to_path_buf(),
        cap_media_info::VideoInfo {
            pixel_format: cap_media_info::Pixel::NV12,
            width: 320,
            height: 240,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(1, 1),
        },
        SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            ..Default::default()
        },
    )
    .unwrap();
    // At one frame per second the GOP is two frames, which NVENC and the
    // other hardware encoders honor; VideoToolbox ignores that GOP but honors
    // a requested keyframe. Asking for both gives two-frame fragments
    // everywhere.
    for index in 0..fragments * 2 {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 320, 240);
        frame.data_mut(0).fill(16 + (index % 200) as u8);
        frame.data_mut(1).fill(128);
        if index % 2 == 0 {
            frame.set_kind(ffmpeg::picture::Type::I);
        }
        encoder
            .queue_frame(frame, Duration::from_secs(first_second + index as u64))
            .unwrap();
    }
    encoder.finish().unwrap();
}

/// A Studio project exactly as the recorder leaves it when the remux after
/// stop does not run: the metadata points at the fragment directory and says
/// `NeedsRemux`. The manifest fields are what every release since 0.6.0
/// writes.
pub(super) fn needs_remux_project(parent: &Path, name: &str, fragments: usize) -> PathBuf {
    let project = parent.join(name);
    encode_display(&project.join(DISPLAY), fragments);
    let project = project.canonicalize().unwrap();
    RecordingMeta {
        platform: None,
        project_path: project.clone(),
        pretty_name: name.into(),
        sharing: None,
        upload: None,
        inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments: vec![MultipleSegment {
                    display: VideoMeta {
                        path: DISPLAY.into(),
                        fps: 1,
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
                status: Some(StudioRecordingStatus::NeedsRemux),
                cursor_shape_version: 0,
                audio_only: false,
                blank: false,
            },
        })),
    }
    .save_for_project()
    .unwrap();
    ProjectConfiguration::default().write(&project).unwrap();
    assert_eq!(fragment_names(&project.join(DISPLAY)).len(), fragments);
    project
}

fn fragment_names(display: &Path) -> Vec<String> {
    let mut paths = fs::read_dir(display)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| RecoveryManager::m4s_fragment_index(path).is_some())
        .collect::<Vec<_>>();
    cap_enc_ffmpeg::fragment_order::sort_fragment_paths(&mut paths);
    paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

fn workspaces(project: &Path) -> Vec<PathBuf> {
    fs::read_dir(project)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".recovery-")
        })
        .collect()
}

/// Backups of original media still on disk. A finished remux deletes its backup
/// and keeps only the publication receipt.
fn original_backups(project: &Path) -> Vec<PathBuf> {
    workspaces(project)
        .into_iter()
        .filter(|workspace| workspace.join("original-segments").exists())
        .collect()
}

fn video_packets(path: &Path) -> usize {
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    input
        .packets()
        .filter(|(stream, _)| stream.index() == index)
        .count()
}

fn status(project: &Path) -> StudioRecordingStatus {
    RecordingMeta::load_for_project(project)
        .unwrap()
        .studio_meta()
        .unwrap()
        .status()
}

/// Video packets in a remux of the untouched recording (the init segment and
/// every fragment but `skip`), made outside the project with the same
/// concatenation finalization uses, so recovery is held to exactly what the
/// remux itself produces on this platform.
fn recorded_frames(project: &Path, skip: Option<&str>) -> usize {
    reference_frames(&project.join(DISPLAY), skip)
}

fn reference_frames(display: &Path, skip: Option<&str>) -> usize {
    let fragments = fragment_names(display)
        .into_iter()
        .filter(|name| Some(name.as_str()) != skip)
        .map(|name| display.join(name))
        .collect::<Vec<_>>();
    let scratch = tempfile::tempdir().unwrap();
    let reference = scratch.path().join("reference.mp4");
    cap_enc_ffmpeg::remux::concatenate_m4s_segments_with_init_validated(
        &display.join("init.mp4"),
        &fragments,
        &reference,
    )
    .unwrap();
    video_packets(&reference)
}

fn remuxed_frames(project: &Path) -> usize {
    assert!(matches!(status(project), StudioRecordingStatus::Complete));
    video_packets(&project.join("content/segments/segment-0/display.mp4"))
}

/// What the editor reads: the metadata, the config and every media byte.
fn layout(project: &Path) -> RecoverySnapshot {
    recovery_snapshot(project).unwrap()
}

fn finalize_publishing_with(
    project: &Path,
    rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<RecoveredRecording, RecoveryError> {
    let incomplete = RecoveryManager::inspect_recording(project).unwrap();
    let mut rename = Some(rename);
    RecoveryManager::finalize_with_publication(
        &incomplete,
        RecoveryPurpose::Finalize,
        copy_recovery_input_with_durability,
        |_, _| Ok(()),
        |project, workspace| publish_recovery_with(project, workspace, rename.take().unwrap()),
        RecoveryLock::acquire,
        None,
    )
}

/// Cuts a publication short after `renames` renames, as a crash or a force
/// quit would, leaving its journal behind.
fn kill_publication_after(project: &Path, renames: usize) {
    let mut calls = 0;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        finalize_publishing_with(project, |source, destination| {
            assert_ne!(calls, renames, "killed before rename {}", calls + 1);
            calls += 1;
            std::fs::rename(source, destination)
        })
    }));
    assert!(result.is_err(), "the publication was not interrupted");
    assert!(project.join(RECOVERY_PUBLICATION).is_file());
}

#[test]
fn needs_remux_recordings_of_every_size_validate_and_remux_in_order() {
    for fragments in [1, 999, 1000, 1356, 5000] {
        let temporary = tempfile::tempdir().unwrap();
        let project = needs_remux_project(
            temporary.path(),
            &format!("Cap {fragments} Café 録画 - Copy (2)"),
            fragments,
        );
        validate_recovery_manifests(&project.join("content"), true).unwrap();
        let recorded = recorded_frames(&project, None);
        let incomplete = RecoveryManager::inspect_recording(&project).unwrap();
        let display = &incomplete.recoverable_segments[0].display_fragments;
        assert_eq!(display.len(), fragments);
        let indexes = display
            .iter()
            .map(|path| RecoveryManager::m4s_fragment_index(path).unwrap())
            .collect::<Vec<_>>();
        assert!(
            indexes.windows(2).all(|pair| pair[0] < pair[1]),
            "{fragments}"
        );
        assert!(RecoveryManager::remux_if_needed(&project).unwrap());
        assert_eq!(remuxed_frames(&project), recorded, "{fragments}");
        assert!(original_backups(&project).is_empty());
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
    }
}

#[test]
fn torn_missing_or_unlisted_tails_still_remux_and_mid_recording_damage_is_refused_untouched() {
    let temporary = tempfile::tempdir().unwrap();
    let make = |name: &str| needs_remux_project(temporary.path(), name, 1356);

    let partial = make("partial last fragment");
    let recorded = recorded_frames(&partial, Some("segment_1356.m4s"));
    let last = partial.join(DISPLAY).join("segment_1356.m4s");
    let bytes = fs::read(&last).unwrap();
    fs::write(&last, &bytes[..bytes.len() / 2]).unwrap();
    assert!(RecoveryManager::remux_if_needed(&partial).unwrap());
    assert_eq!(remuxed_frames(&partial), recorded);

    let missing = make("missing last fragment");
    let recorded = recorded_frames(&missing, Some("segment_1356.m4s"));
    fs::remove_file(missing.join(DISPLAY).join("segment_1356.m4s")).unwrap();
    assert!(RecoveryManager::remux_if_needed(&missing).unwrap());
    assert_eq!(remuxed_frames(&missing), recorded);

    let unlisted = make("missing manifest");
    let recorded = recorded_frames(&unlisted, None);
    fs::remove_file(unlisted.join(DISPLAY).join("manifest.json")).unwrap();
    assert!(RecoveryManager::remux_if_needed(&unlisted).unwrap());
    assert_eq!(remuxed_frames(&unlisted), recorded);

    let damaged = make("damaged middle fragment");
    let middle = damaged.join(DISPLAY).join("segment_700.m4s");
    let bytes = fs::read(&middle).unwrap();
    fs::write(&middle, &bytes[..bytes.len() / 2]).unwrap();
    let before = layout(&damaged);
    let error = RecoveryManager::remux_if_needed(&damaged).unwrap_err();
    assert!(error.to_string().contains("segment_700.m4s"), "{error}");
    assert_eq!(layout(&damaged), before);
    assert!(workspaces(&damaged).is_empty());

    let no_meta = make("metadata None");
    fs::remove_file(no_meta.join("recording-meta.json")).unwrap();
    let before = layout(&no_meta);
    assert!(RecoveryManager::inspect_recording(&no_meta).is_none());
    assert!(!RecoveryManager::remux_if_needed(&no_meta).unwrap());
    RecoveryManager::restore_interrupted_recovery(&no_meta).unwrap();
    assert_eq!(layout(&no_meta), before);
}

#[test]
fn a_publication_killed_at_any_step_relaunches_to_the_original_layout() {
    for renames in 0..=3 {
        let temporary = tempfile::tempdir().unwrap();
        let project = needs_remux_project(temporary.path(), "killed", 40);
        let recorded = recorded_frames(&project, None);
        let before = layout(&project);
        if renames == 0 {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let incomplete = RecoveryManager::inspect_recording(&project).unwrap();
                RecoveryManager::finalize_with_operations(
                    &incomplete,
                    RecoveryPurpose::Finalize,
                    |_, _, _| panic!("killed while staging"),
                    |_, _| Ok(()),
                )
            }));
            assert!(result.is_err());
        } else {
            kill_publication_after(&project, renames);
        }
        RecoveryManager::restore_interrupted_recovery(&project).unwrap();
        assert_eq!(layout(&project), before, "killed after {renames} renames");
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
        assert!(matches!(
            status(&project),
            StudioRecordingStatus::NeedsRemux
        ));
        assert_eq!(
            RecoveryManager::inspect_recording(&project)
                .unwrap()
                .recoverable_segments[0]
                .display_fragments
                .len(),
            40
        );
        assert!(RecoveryManager::remux_if_needed(&project).unwrap());
        assert_eq!(remuxed_frames(&project), recorded);
    }
}

#[test]
fn a_rollback_killed_at_any_step_relaunches_to_the_original_layout() {
    // Publication renames are 1 (segments out), 2 (recovered segments in),
    // 3 (config), 4 (metadata). A failure at 3 or 4 rolls back with up to
    // three more renames; a kill can land after any of them.
    for failure in 2..=4 {
        for killed_after in failure..=failure + 3 {
            let temporary = tempfile::tempdir().unwrap();
            let project = needs_remux_project(temporary.path(), "rollback killed", 20);
            let before = layout(&project);
            let mut calls = 0;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                finalize_publishing_with(&project, |source, destination| {
                    calls += 1;
                    if calls == failure {
                        return Err(std::io::Error::other("injected sharing violation"));
                    }
                    assert!(calls <= killed_after, "killed during rollback");
                    std::fs::rename(source, destination)
                })
            }));
            let _ = result;
            RecoveryManager::restore_interrupted_recovery(&project).unwrap();
            assert_eq!(
                layout(&project),
                before,
                "failure at {failure}, killed after {killed_after}"
            );
            assert!(!project.join(RECOVERY_PUBLICATION).exists());
        }
    }
}

#[test]
fn a_failed_publication_rolls_back_and_leaves_no_copy_behind() {
    for failure in 1..=4 {
        let temporary = tempfile::tempdir().unwrap();
        let project = needs_remux_project(temporary.path(), "rolled back", 20);
        let before = layout(&project);
        let mut calls = 0;
        let error = finalize_publishing_with(&project, |source, destination| {
            calls += 1;
            if calls == failure {
                return Err(std::io::Error::other("injected sharing violation"));
            }
            std::fs::rename(source, destination)
        })
        .unwrap_err();
        assert!(error.to_string().contains("injected"), "{error}");
        assert_eq!(layout(&project), before, "failure at rename {failure}");
        assert!(
            workspaces(&project).is_empty(),
            "failure at rename {failure}"
        );
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
    }
}

#[test]
fn a_rollback_that_windows_refuses_is_finished_by_the_next_open() {
    for failure in 2..=4 {
        let temporary = tempfile::tempdir().unwrap();
        let project = needs_remux_project(temporary.path(), "rollback refused", 20);
        let recorded = recorded_frames(&project, None);
        let before = layout(&project);
        let mut calls = 0;
        let error = finalize_publishing_with(&project, |source, destination| {
            calls += 1;
            if calls >= failure {
                return Err(std::io::Error::other("injected sharing violation"));
            }
            std::fs::rename(source, destination)
        })
        .unwrap_err();
        if failure > 2 {
            assert!(error.to_string().contains("rollback failed"), "{error}");
            assert!(project.join(RECOVERY_PUBLICATION).is_file());
        }
        RecoveryManager::restore_interrupted_recovery(&project).unwrap();
        assert_eq!(layout(&project), before, "failure at rename {failure}");
        assert!(!project.join(RECOVERY_PUBLICATION).exists());
        assert!(RecoveryManager::remux_if_needed(&project).unwrap());
        assert_eq!(remuxed_frames(&project), recorded);
    }
}

/// The layout 0.6.3 leaves behind: the recovered segments were installed, the
/// metadata never was, and its reconciliation then finished the journal, so
/// nothing would ever roll it back.
fn stranded_by_an_older_build(project: &Path, renames: usize) -> PathBuf {
    kill_publication_after(project, renames);
    fs::remove_file(project.join(RECOVERY_PUBLICATION)).unwrap();
    let [workspace] = workspaces(project).try_into().unwrap();
    workspace
}

fn mark_failed(project: &Path) {
    let mut meta = RecordingMeta::load_for_project(project).unwrap();
    if let RecordingMetaInner::Studio(studio) = &mut meta.inner
        && let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut()
    {
        inner.status = Some(StudioRecordingStatus::Failed {
            error: "No recoverable segments found".into(),
        });
    }
    meta.save_for_project().unwrap();
}

#[test]
fn projects_an_older_build_stranded_are_restored_and_open_again() {
    #[derive(Debug, Clone, Copy)]
    enum Variant {
        SegmentsInstalled,
        ConfigInstalled,
        SegmentsMissing,
        MarkedFailed,
        EmptyDisplayLeftOver,
        SecondAttemptBackup,
        ReadOnlyMedia,
    }
    for variant in [
        Variant::SegmentsInstalled,
        Variant::ConfigInstalled,
        Variant::SegmentsMissing,
        Variant::MarkedFailed,
        Variant::EmptyDisplayLeftOver,
        Variant::SecondAttemptBackup,
        Variant::ReadOnlyMedia,
    ] {
        let temporary = tempfile::tempdir().unwrap();
        let project = needs_remux_project(temporary.path(), "Cap Ünïcode - Copy (2)", 30);
        let recorded = recorded_frames(&project, None);
        let original_meta = fs::read(project.join("recording-meta.json")).unwrap();
        let before = layout(&project);
        if matches!(variant, Variant::ReadOnlyMedia) {
            for entry in fs::read_dir(project.join(DISPLAY)).unwrap().flatten() {
                let mut permissions = entry.metadata().unwrap().permissions();
                permissions.set_readonly(true);
                fs::set_permissions(entry.path(), permissions).unwrap();
            }
        }
        let renames = match variant {
            Variant::SegmentsMissing => 1,
            Variant::ConfigInstalled => 3,
            _ => 2,
        };
        let workspace = stranded_by_an_older_build(&project, renames);
        match variant {
            Variant::MarkedFailed => mark_failed(&project),
            Variant::EmptyDisplayLeftOver => {
                fs::create_dir_all(project.join(DISPLAY)).unwrap();
            }
            Variant::SecondAttemptBackup => {
                let second = project.join(format!(".recovery-{}", uuid::Uuid::new_v4()));
                create_private_recovery_dir(&second).unwrap();
                copy_recovery_input(
                    &project.join("content/segments"),
                    &second.join("original-segments"),
                )
                .unwrap();
                fs::write(second.join("original-recording-meta.json"), &original_meta).unwrap();
            }
            _ => {}
        }
        if !matches!(variant, Variant::SegmentsMissing) {
            assert!(
                editor_cannot_find_display(&project),
                "{variant:?} is not stranded"
            );
        }

        RecoveryManager::restore_interrupted_recovery(&project).unwrap();

        let after = layout(&project);
        for (path, digest) in &before {
            if path.starts_with("content") {
                assert_eq!(after.get(path), Some(digest), "{variant:?} {path:?}");
            }
        }
        assert_eq!(
            fs::read(project.join("recording-meta.json")).unwrap(),
            original_meta,
            "{variant:?}"
        );
        assert_eq!(
            layout(&project).get(Path::new("project-config.json")),
            before.get(Path::new("project-config.json")),
            "{variant:?}"
        );
        assert!(!editor_cannot_find_display(&project), "{variant:?}");
        if !matches!(variant, Variant::SegmentsMissing) {
            assert!(
                workspace
                    .join("displaced-segments/segment-0/display.mp4")
                    .is_file(),
                "{variant:?}: the recovered output is kept, not deleted"
            );
        }
        // Settled: opening again changes nothing.
        let settled = layout(&project);
        RecoveryManager::restore_interrupted_recovery(&project).unwrap();
        assert_eq!(layout(&project), settled, "{variant:?}");
        if matches!(variant, Variant::ReadOnlyMedia) {
            for entry in fs::read_dir(project.join(DISPLAY)).unwrap().flatten() {
                let mut permissions = entry.metadata().unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                fs::set_permissions(entry.path(), permissions).unwrap();
            }
        }
        assert!(RecoveryManager::remux_if_needed(&project).unwrap());
        assert_eq!(remuxed_frames(&project), recorded, "{variant:?}");
    }
}

fn editor_cannot_find_display(project: &Path) -> bool {
    let display = project.join(DISPLAY);
    !display.is_dir() || fragment_names(&display).is_empty()
}

#[test]
fn a_restore_killed_at_any_step_finishes_on_the_next_open() {
    // Restoration writes the original metadata, then moves the project's
    // segments aside, then moves the backup in. Rebuild each intermediate
    // state by hand and reopen it.
    for step in 0..=2 {
        let temporary = tempfile::tempdir().unwrap();
        let project = needs_remux_project(temporary.path(), "restore killed", 12);
        let original_meta = fs::read(project.join("recording-meta.json")).unwrap();
        let before = layout(&project);
        let workspace = stranded_by_an_older_build(&project, 2);
        mark_failed(&project);
        if step >= 1 {
            fs::write(project.join("recording-meta.json"), &original_meta).unwrap();
        }
        if step >= 2 {
            fs::rename(
                project.join("content/segments"),
                workspace.join("displaced-segments"),
            )
            .unwrap();
        }
        RecoveryManager::restore_interrupted_recovery(&project).unwrap();
        assert_eq!(layout(&project), before, "killed after step {step}");
    }
}

#[test]
fn restoration_leaves_settled_and_repaired_projects_alone() {
    let temporary = tempfile::tempdir().unwrap();

    // A finished remux whose backup was kept for a preparing editor.
    let committed = needs_remux_project(temporary.path(), "committed", 10);
    let recorded = recorded_frames(&committed, None);
    let incomplete = RecoveryManager::inspect_recording(&committed).unwrap();
    RecoveryManager::finalize_with_publication(
        &incomplete,
        RecoveryPurpose::Finalize,
        copy_recovery_input_with_durability,
        |_, _| Ok(()),
        publish_recovery,
        RecoveryLock::acquire,
        None,
    )
    .unwrap();
    assert_eq!(workspaces(&committed).len(), 1);
    let settled = layout(&committed);
    RecoveryManager::restore_interrupted_recovery(&committed).unwrap();
    assert_eq!(layout(&committed), settled);
    assert_eq!(remuxed_frames(&committed), recorded);

    // A user who already copied their fragments back by hand.
    let repaired = needs_remux_project(temporary.path(), "repaired", 10);
    let workspace = stranded_by_an_older_build(&repaired, 2);
    fs::remove_dir_all(repaired.join("content/segments")).unwrap();
    copy_recovery_input(
        &workspace.join("original-segments"),
        &repaired.join("content/segments"),
    )
    .unwrap();
    let settled = layout(&repaired);
    RecoveryManager::restore_interrupted_recovery(&repaired).unwrap();
    assert_eq!(layout(&repaired), settled);
    assert!(workspace.join("original-segments").is_dir());

    // A backup belonging to different metadata is never applied.
    let foreign = needs_remux_project(temporary.path(), "foreign", 10);
    let workspace = stranded_by_an_older_build(&foreign, 2);
    fs::write(
        workspace.join("original-recording-meta.json"),
        br#"{"pretty_name":"someone else","segments":[]}"#,
    )
    .unwrap();
    let settled = layout(&foreign);
    RecoveryManager::restore_interrupted_recovery(&foreign).unwrap();
    assert_eq!(layout(&foreign), settled);
}

#[test]
fn a_remux_while_another_open_holds_the_project_changes_nothing() {
    let temporary = tempfile::tempdir().unwrap();
    let project = needs_remux_project(temporary.path(), "two opens", 200);
    let recorded = recorded_frames(&project, None);
    let before = layout(&project);
    {
        let _held = RecoveryLock::acquire(&project).unwrap();
        let other = project.clone();
        let result = std::thread::spawn(move || RecoveryManager::remux_if_needed(&other))
            .join()
            .unwrap();
        assert!(result.is_err());
        assert_eq!(layout(&project), before);
    }

    let results = (0..2)
        .map(|_| {
            let project = project.clone();
            std::thread::spawn(move || RecoveryManager::remux_if_needed(&project))
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect::<Vec<_>>();
    assert!(
        results.iter().any(|result| matches!(result, Ok(true))),
        "{results:?}"
    );
    assert_eq!(remuxed_frames(&project), recorded);
    assert!(original_backups(&project).is_empty());
    assert!(!project.join(RECOVERY_PUBLICATION).exists());
}

#[test]
fn a_full_disk_while_staging_leaves_the_recording_as_it_was() {
    let temporary = tempfile::tempdir().unwrap();
    let project = needs_remux_project(temporary.path(), "disk full", 300);
    let before = layout(&project);
    let incomplete = RecoveryManager::inspect_recording(&project).unwrap();
    let error = RecoveryManager::finalize_with_operations(
        &incomplete,
        RecoveryPurpose::Finalize,
        |source, destination, durability| {
            copy_recovery_input_with_durability(source, destination, durability)?;
            if source.ends_with("content") {
                // The volume fills as the last fragment lands.
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
            }
            Ok(())
        },
        |_, _| Ok(()),
    )
    .unwrap_err();
    assert!(
        matches!(&error, RecoveryError::Io(io) if io.kind() == std::io::ErrorKind::StorageFull),
        "{error}"
    );
    assert_eq!(layout(&project), before);
    assert!(workspaces(&project).is_empty());
}

#[cfg(unix)]
#[test]
fn restoration_never_follows_a_linked_content_directory_out_of_the_recording() {
    let temporary = tempfile::tempdir().unwrap();
    let project = needs_remux_project(temporary.path(), "linked content", 10);
    let workspace = stranded_by_an_older_build(&project, 2);
    let outside = temporary.path().join("outside");
    fs::rename(project.join("content"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, project.join("content")).unwrap();
    let listing = |path: &Path| {
        let mut files = Vec::new();
        let mut pending = vec![path.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    pending.push(entry.path());
                } else {
                    files.push((entry.path(), fs::read(entry.path()).unwrap()));
                }
            }
        }
        files.sort();
        files
    };
    let outside_files = listing(&outside);

    assert!(RecoveryManager::restore_interrupted_recovery(&project).is_err());

    assert_eq!(listing(&outside), outside_files);
    assert!(workspace.join("original-segments").is_dir());
    assert!(!workspace.join("displaced-segments").exists());
}

fn studio(project: &Path) -> StudioRecordingMeta {
    RecordingMeta::load_for_project(project)
        .unwrap()
        .studio_meta()
        .unwrap()
        .clone()
}

#[test]
fn restart_groups_and_pending_fragments_are_footage_a_direct_read_misses() {
    let temporary = tempfile::tempdir().unwrap();

    let plain = needs_remux_project(temporary.path(), "plain", 10);
    assert!(!RecoveryManager::has_media_beyond_direct_read(
        &plain,
        &studio(&plain)
    ));
    fs::create_dir(plain.join(DISPLAY).join("respawn-1")).unwrap();
    assert!(
        !RecoveryManager::has_media_beyond_direct_read(&plain, &studio(&plain)),
        "an empty restart directory holds no footage"
    );

    let restarted = needs_remux_project(temporary.path(), "restarted", 10);
    encode_display_from(&restarted.join(DISPLAY).join("respawn-1"), 8, 20);
    assert!(RecoveryManager::has_media_beyond_direct_read(
        &restarted,
        &studio(&restarted)
    ));

    let pending = needs_remux_project(temporary.path(), "pending", 10);
    let display = pending.join(DISPLAY);
    fs::rename(
        display.join("segment_010.m4s"),
        display.join("segment_010.m4s.tmp"),
    )
    .unwrap();
    assert!(RecoveryManager::has_media_beyond_direct_read(
        &pending,
        &studio(&pending)
    ));

    let journaled = needs_remux_project(temporary.path(), "journaled", 4);
    fs::write(
        journaled
            .join("content/segments/segment-0")
            .join(crate::cursor::CURSOR_JOURNAL_FILE_NAME),
        b"{\"clicks\":[],\"moves\":[]}\n",
    )
    .unwrap();
    assert!(RecoveryManager::has_media_beyond_direct_read(
        &journaled,
        &studio(&journaled)
    ));
}

#[test]
fn recovering_a_restarted_recording_keeps_the_footage_of_every_muxer() {
    let temporary = tempfile::tempdir().unwrap();
    let project = needs_remux_project(temporary.path(), "restarted Café", 10);
    let respawn = project.join(DISPLAY).join("respawn-1");
    encode_display_from(&respawn, 8, 20);
    let first = recorded_frames(&project, None);
    let second = reference_frames(&respawn, None);

    let incomplete = RecoveryManager::inspect_recording(&project).unwrap();
    RecoveryManager::salvage(&incomplete).unwrap();

    assert_eq!(remuxed_frames(&project), first + second);
    let output = project.join("content/segments/segment-0/display.mp4");
    let duration = ffmpeg::format::input(&output).unwrap().duration() as f64
        / f64::from(ffmpeg::ffi::AV_TIME_BASE);
    assert!(
        duration >= 34.0,
        "both muxers' footage, 36 s in all, is in the recovered recording: {duration}"
    );
}

#[test]
fn crash_recovery_folds_delta_journals_and_preserves_legacy_sidecars() {
    use cap_project::{
        CursorClickEvent, CursorEvents, CursorMoveEvent, KEYBOARD_EVENTS_FILE_NAME, KeyPressEvent,
        KeyboardEvents, LEGACY_KEYBOARD_EVENTS_FILE_NAME,
    };

    let temporary = tempfile::tempdir().unwrap();

    let crashed = needs_remux_project(temporary.path(), "crashed-journals", 4);
    let segment = crashed.join("content/segments/segment-0");
    let mut meta = RecordingMeta::load_for_project(&crashed).unwrap();
    if let RecordingMetaInner::Studio(studio) = &mut meta.inner
        && let StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut()
    {
        inner.status = Some(StudioRecordingStatus::InProgress);
        inner.segments.clear();
    }
    meta.save_for_project().unwrap();

    let batch1_cursor = CursorEvents {
        clicks: vec![CursorClickEvent {
            active_modifiers: vec![],
            cursor_num: 0,
            cursor_id: "0".into(),
            time_ms: 100.0,
            down: true,
        }],
        moves: vec![
            CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: "0".into(),
                time_ms: 16.0,
                x: 0.25,
                y: 0.5,
            },
            CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: "0".into(),
                time_ms: 32.0,
                x: 0.35,
                y: 0.55,
            },
        ],
    };
    let batch2_cursor = CursorEvents {
        clicks: vec![CursorClickEvent {
            active_modifiers: vec![],
            cursor_num: 0,
            cursor_id: "0".into(),
            time_ms: 200.0,
            down: false,
        }],
        moves: vec![CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "1".into(),
            time_ms: 200.0,
            x: 0.75,
            y: 0.25,
        }],
    };
    let batch1_keys = KeyboardEvents {
        presses: vec![KeyPressEvent {
            key: "a".into(),
            key_code: "KeyA".into(),
            time_ms: 50.0,
            down: true,
        }],
    };
    let batch2_keys = KeyboardEvents {
        presses: vec![KeyPressEvent {
            key: "a".into(),
            key_code: "KeyA".into(),
            time_ms: 120.0,
            down: false,
        }],
    };

    let mut cursor_jsonl = Vec::new();
    cursor_jsonl.extend_from_slice(&serde_json::to_vec(&batch1_cursor).unwrap());
    cursor_jsonl.push(b'\n');
    cursor_jsonl.extend_from_slice(&serde_json::to_vec(&batch2_cursor).unwrap());
    cursor_jsonl.push(b'\n');
    cursor_jsonl.extend_from_slice(b"{\"clicks\":[],\"moves\":[{\"time_ms\":999");
    fs::write(
        segment.join(crate::cursor::CURSOR_JOURNAL_FILE_NAME),
        &cursor_jsonl,
    )
    .unwrap();

    let mut keyboard_jsonl = Vec::new();
    keyboard_jsonl.extend_from_slice(&serde_json::to_vec(&batch1_keys).unwrap());
    keyboard_jsonl.push(b'\n');
    keyboard_jsonl.extend_from_slice(&serde_json::to_vec(&batch2_keys).unwrap());
    keyboard_jsonl.push(b'\n');
    keyboard_jsonl.extend_from_slice(b"{\"presses\":[{\"key\":\"truncated\"");
    fs::write(
        segment.join(crate::cursor::KEYBOARD_JOURNAL_FILE_NAME),
        &keyboard_jsonl,
    )
    .unwrap();

    let incomplete = RecoveryManager::inspect_recording(&crashed).unwrap();
    assert_eq!(
        incomplete.recoverable_segments[0].cursor_path,
        Some(segment.join(crate::cursor::CURSOR_JOURNAL_FILE_NAME))
    );

    let recovered = RecoveryManager::recover(&incomplete).unwrap();
    let StudioRecordingMeta::MultipleSegments { inner } = &recovered.meta else {
        panic!("expected segmented metadata");
    };
    assert_eq!(
        inner.segments[0].cursor.as_ref().map(|p| p.as_str()),
        Some("content/segments/segment-0/cursor.json")
    );
    assert_eq!(
        inner.segments[0].keyboard.as_ref().map(|p| p.as_str()),
        Some("content/segments/segment-0/keyboard.bin")
    );
    assert!(
        !segment
            .join(crate::cursor::CURSOR_JOURNAL_FILE_NAME)
            .exists()
    );
    assert!(
        !segment
            .join(crate::cursor::KEYBOARD_JOURNAL_FILE_NAME)
            .exists()
    );

    let loaded_cursor = CursorEvents::load_from_file(&segment.join("cursor.json")).unwrap();
    let expected_clicks = [batch1_cursor.clicks, batch2_cursor.clicks].concat();
    let expected_moves = [batch1_cursor.moves, batch2_cursor.moves].concat();
    assert_eq!(loaded_cursor.clicks, expected_clicks);
    assert_eq!(loaded_cursor.moves, expected_moves);

    let loaded_keys =
        KeyboardEvents::load_from_file(&segment.join(KEYBOARD_EVENTS_FILE_NAME)).unwrap();
    let expected_presses = [batch1_keys.presses, batch2_keys.presses].concat();
    assert_eq!(loaded_keys.presses, expected_presses);

    let legacy = needs_remux_project(temporary.path(), "legacy-sidecars", 4);
    let legacy_segment = legacy.join("content/segments/segment-0");
    let expected_legacy_cursor = CursorEvents {
        clicks: expected_clicks,
        moves: expected_moves,
    };
    let expected_legacy_keys = KeyboardEvents {
        presses: expected_presses,
    };
    fs::write(
        legacy_segment.join("cursor.json"),
        serde_json::to_vec(&expected_legacy_cursor).unwrap(),
    )
    .unwrap();
    fs::write(
        legacy_segment.join(LEGACY_KEYBOARD_EVENTS_FILE_NAME),
        serde_json::to_vec(&expected_legacy_keys).unwrap(),
    )
    .unwrap();

    let incomplete_legacy = RecoveryManager::inspect_recording(&legacy).unwrap();
    assert_eq!(
        incomplete_legacy.recoverable_segments[0].cursor_path,
        Some(legacy_segment.join("cursor.json"))
    );
    let recovered_legacy = RecoveryManager::recover(&incomplete_legacy).unwrap();
    let StudioRecordingMeta::MultipleSegments { inner } = &recovered_legacy.meta else {
        panic!("expected segmented metadata");
    };
    assert_eq!(
        inner.segments[0].cursor.as_ref().map(|p| p.as_str()),
        Some("content/segments/segment-0/cursor.json")
    );
    assert_eq!(
        inner.segments[0].keyboard.as_ref().map(|p| p.as_str()),
        Some("content/segments/segment-0/keyboard.json")
    );
    let loaded_legacy_cursor =
        CursorEvents::load_from_file(&legacy_segment.join("cursor.json")).unwrap();
    assert_eq!(loaded_legacy_cursor.clicks, expected_legacy_cursor.clicks);
    assert_eq!(loaded_legacy_cursor.moves, expected_legacy_cursor.moves);
    let loaded_legacy_keys =
        KeyboardEvents::load_from_file(&legacy_segment.join(LEGACY_KEYBOARD_EVENTS_FILE_NAME))
            .unwrap();
    assert_eq!(loaded_legacy_keys.presses, expected_legacy_keys.presses);
}
