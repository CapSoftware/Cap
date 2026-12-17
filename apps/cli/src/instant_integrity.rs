use std::{io, path::Path};

use cap_project::{InstantRecordingMeta, RecordingMeta, RecordingMetaInner};
use cap_recording::{instant_audio, instant_video};

const UNVERIFIED: &str =
    "Recording integrity could not be checked. The recording was saved locally only.";
pub(crate) const BOTH: &str =
    "Audio and video are incomplete. The recording was saved locally only.";

const AUDIO: &str = "This recording has incomplete audio.";
const VIDEO: &str = "This recording has incomplete video.";
const AUDIO_VIDEO: &str = "This recording has incomplete audio and video.";
const UNVERIFIED_COPY: &str =
    "The recording was copied, but its audio and video could not be verified.";

pub(crate) fn merge_warnings<'a>(
    previous: Option<&'a str>,
    current: Option<&'a str>,
) -> Option<&'a str> {
    let (Some(previous), Some(current)) = (previous, current) else {
        return current.or(previous);
    };
    let messages = [previous, current];
    if messages.contains(&UNVERIFIED_COPY) {
        return Some(UNVERIFIED_COPY);
    }
    if previous == current || current == UNVERIFIED {
        return Some(previous);
    }
    if previous == UNVERIFIED {
        return Some(current);
    }
    if messages
        .iter()
        .any(|message| matches!(*message, BOTH | AUDIO_VIDEO))
        || messages
            .iter()
            .any(|message| matches!(*message, instant_audio::INCOMPLETE_MESSAGE | AUDIO))
            && messages
                .iter()
                .any(|message| matches!(*message, instant_video::INCOMPLETE_MESSAGE | VIDEO))
    {
        return Some(AUDIO_VIDEO);
    }
    Some(current)
}

fn canonical_error(error: &str) -> Option<&'static str> {
    if error.starts_with("Could not check recorded video: ")
        || error.starts_with("Could not check recorded audio: ")
    {
        return Some(UNVERIFIED);
    }
    [
        instant_audio::INCOMPLETE_MESSAGE,
        instant_video::INCOMPLETE_MESSAGE,
        BOTH,
        UNVERIFIED,
    ]
    .into_iter()
    .find(|&message| message == error)
}

pub(crate) fn known_error(error: &str) -> bool {
    canonical_error(error).is_some()
}

pub(crate) fn warning(project: &Path) -> io::Result<Option<&'static str>> {
    Ok(
        match (
            instant_audio::is_incomplete(project)?,
            instant_video::is_incomplete(project)?,
        ) {
            (true, true) => Some(AUDIO_VIDEO),
            (true, false) => Some(AUDIO),
            (false, true) => Some(VIDEO),
            (false, false) => None,
        },
    )
}

pub(crate) fn saved_warning(project: &Path) -> io::Result<Option<&'static str>> {
    let metadata = project.join("recording-meta.json");
    let mut saved = None;
    match metadata.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(info) if !info.is_file() => return Err(io::Error::other("Invalid recording metadata")),
        Ok(_) => {
            let meta = RecordingMeta::load_for_project(project)
                .map_err(|error| io::Error::other(error.to_string()))?;
            if let RecordingMetaInner::Instant(InstantRecordingMeta::Failed { error }) = &meta.inner
            {
                saved = canonical_error(error);
            }
            if let Some(cap_project::UploadMeta::Failed { error }) = &meta.upload {
                saved = merge_warnings(saved, canonical_error(error));
            }
        }
    }
    let intent = match saved_intent_warning(project) {
        Ok(intent) => intent,
        Err(_) if saved.is_some() => return Ok(saved),
        Err(error) => return Err(error),
    };
    Ok(merge_warnings(saved, intent))
}

fn saved_intent_warning(project: &Path) -> io::Result<Option<&'static str>> {
    let path = project.join("instant-upload.json");
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() > 65536 {
        return Err(io::Error::other("Invalid Instant upload intent"));
    }
    let serde_json::Value::Object(intent) = serde_json::from_slice(&std::fs::read(path)?)? else {
        return Err(io::Error::other("Invalid Instant upload intent"));
    };
    match intent.get("last_error") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(error)) => Ok(canonical_error(error)),
        Some(_) => Err(io::Error::other("Invalid Instant upload error")),
    }
}

fn check_error(error: impl std::fmt::Display) -> String {
    format!("Could not check recording integrity: {error}")
}

pub(crate) fn require_complete(project: &Path) -> Result<(), String> {
    instant_video::ensure_finished(&project.join("content"))?;
    let saved = saved_warning(project);
    let current = warning(project).map_err(check_error)?;
    if let Some(message) = merge_warnings(saved.map_err(check_error)?, current) {
        return Err(message.into());
    }
    Ok(())
}

pub(crate) fn redact_for_display(project: &Path, meta: &mut RecordingMeta) -> Option<String> {
    if !matches!(meta.inner, RecordingMetaInner::Instant(_)) {
        return None;
    }
    if let Err(error) = instant_video::ensure_finished(&project.join("content")) {
        meta.sharing = None;
        meta.upload = None;
        meta.inner =
            RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording: false });
        return Some(error);
    }
    let error = require_complete(project).err()?;
    meta.sharing = None;
    meta.upload = None;
    meta.inner = RecordingMetaInner::Instant(InstantRecordingMeta::Failed {
        error: error.clone(),
    });
    Some(error)
}

pub(crate) const UPLOAD_SOURCE: &str = "CAP_CLI_INSTANT_UPLOAD_SOURCE";

pub(crate) fn require_publishable_project(project: &Path) -> Result<(), String> {
    require_complete(project)?;
    let meta = RecordingMeta::load_for_project(project).map_err(check_error)?;
    if !matches!(
        meta.inner,
        RecordingMetaInner::Instant(InstantRecordingMeta::Complete { .. })
    ) {
        return Err("Finish or recover the Instant recording before sharing.".into());
    }
    if !project
        .join("content")
        .metadata()
        .map_err(check_error)?
        .is_dir()
    {
        return Err(UNVERIFIED.into());
    }
    Ok(())
}

fn check_source(project: &Path) -> Result<(), String> {
    if let Some(message) = warning(project).map_err(check_error)? {
        return Err(message.into());
    }
    let is_bundle = project
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cap"));
    let meta_path = project.join("recording-meta.json");
    match meta_path.symlink_metadata() {
        Ok(info) if info.is_file() => match RecordingMeta::load_for_project(project) {
            Ok(meta) if matches!(meta.inner, RecordingMetaInner::Instant(_)) => {
                return require_publishable_project(project);
            }
            Err(_) if is_bundle => return Err(UNVERIFIED.into()),
            _ => {}
        },
        Ok(_) if is_bundle => return Err(UNVERIFIED.into()),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(check_error(error)),
        _ => {}
    }
    let content = project.join("content");
    if is_bundle {
        instant_video::ensure_finished(&content)?;
    } else {
        instant_video::ensure_local_finished(&content)?;
    }
    match saved_intent_warning(project) {
        Ok(Some(error)) => Err(error.into()),
        Err(error) if is_bundle => Err(check_error(error)),
        _ => Ok(()),
    }
}

fn matches_recording_file(path: &Path, content: &Path) -> io::Result<bool> {
    let original = content.join("output.mp4");
    if original.try_exists()? && crate::file_identity::is_same_file(path, &original)? {
        return Ok(true);
    }
    for track in ["audio", "display"] {
        let root = content.join(track);
        match root.symlink_metadata() {
            Ok(info) if info.is_dir() => {}
            Ok(_) => return Err(io::Error::other("Invalid recording track directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        for entry in std::fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && crate::file_identity::is_same_file(path, &entry.path())?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn check_output(path: &Path) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let output = path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("output.mp4"));
    let track = parent.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case("display") || name.eq_ignore_ascii_case("audio")
    });
    let content = if track {
        parent.parent()
    } else if output {
        Some(parent)
    } else {
        None
    };
    if let Some(content) = content {
        if content
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("content"))
            && let Some(project) = content.parent()
        {
            check_source(project)?;
        } else {
            instant_audio::require_uploadable(content)?;
            instant_video::require_uploadable(content)?;
            instant_video::ensure_local_finished(content)?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path.metadata().map_err(check_error)?.nlink() == 1 {
            return Ok(());
        }
    }
    for project in parent.ancestors() {
        let project = if project
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("content"))
        {
            let Some(root) = project.parent() else {
                continue;
            };
            root
        } else if project == parent
            || project
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cap"))
        {
            project
        } else {
            continue;
        };
        let content = project.join("content");
        if !content.is_dir() {
            continue;
        }
        if let Err(error) = check_source(project)
            && matches_recording_file(path, &content).map_err(check_error)?
        {
            return Err(error);
        }
    }
    Ok(())
}

pub(crate) fn require_uploadable_file(path: &Path) -> Result<(), String> {
    if let Some(project) = std::env::var_os(UPLOAD_SOURCE) {
        require_publishable_project(Path::new(&project))?;
    }
    check_output(path)?;
    let resolved = path.canonicalize().map_err(check_error)?;
    if resolved != path {
        check_output(&resolved)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn separate_markers_and_failed_metadata_survive_reopening() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path();
        let content = path.join("content");
        fs::create_dir(&content).unwrap();
        let video = content.join(".instant-video-incomplete");
        let audio = content.join(".instant-audio-incomplete");
        assert_eq!(warning(path).unwrap(), None);
        fs::write(&video, []).unwrap();
        assert_eq!(
            warning(path).unwrap(),
            Some("This recording has incomplete video.")
        );
        fs::write(&audio, []).unwrap();
        assert_eq!(
            warning(path).unwrap(),
            Some("This recording has incomplete audio and video.")
        );
        fs::remove_file(video).unwrap();
        assert_eq!(
            warning(path).unwrap(),
            Some("This recording has incomplete audio.")
        );
        fs::remove_file(audio).unwrap();
        for error in [
            instant_audio::INCOMPLETE_MESSAGE,
            instant_video::INCOMPLETE_MESSAGE,
            BOTH,
        ] {
            RecordingMeta {
                platform: None,
                project_path: path.into(),
                pretty_name: "Local only".into(),
                sharing: None,
                inner: RecordingMetaInner::Instant(InstantRecordingMeta::Failed {
                    error: error.into(),
                }),
                upload: None,
            }
            .save_for_project()
            .unwrap();
            assert_eq!(warning(path).unwrap(), None);
            assert_eq!(require_complete(path).unwrap_err(), error);
        }
        assert!(!known_error("other failure"));
    }

    #[test]
    fn saved_audio_loss_and_late_video_marker_are_both_reported() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        fs::create_dir(project.join("content")).unwrap();
        fs::write(
            project.join("instant-upload.json"),
            serde_json::json!({"last_error":instant_audio::INCOMPLETE_MESSAGE}).to_string(),
        )
        .unwrap();
        fs::write(project.join("content/.instant-video-incomplete"), []).unwrap();
        assert_eq!(require_complete(project).unwrap_err(), AUDIO_VIDEO);
    }

    #[test]
    fn queue_warning_survives_without_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let intent = dir.path().join("instant-upload.json");
        fs::write(&intent, br#"{"last_error":"timeout"}"#).unwrap();
        require_complete(dir.path()).unwrap();
        for message in [
            instant_video::INCOMPLETE_MESSAGE,
            instant_audio::INCOMPLETE_MESSAGE,
        ] {
            fs::write(
                &intent,
                serde_json::json!({"last_error":message}).to_string(),
            )
            .unwrap();
            assert_eq!(require_complete(dir.path()).unwrap_err(), message);
        }
    }

    #[test]
    fn marker_read_errors_in_saved_state_block_an_otherwise_complete_movie() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("capture.cap");
        fs::create_dir_all(project.join("content")).unwrap();
        let output = project.join("content/output.mp4");
        fs::write(&output, b"saved").unwrap();
        let meta = project.join("recording-meta.json");
        let intent = project.join("instant-upload.json");
        for track in ["audio", "video"] {
            let error = format!("Could not check recorded {track}: denied");
            fs::write(&meta, br#"{"pretty_name":"Prior","fps":30}"#).unwrap();
            fs::write(
                &intent,
                serde_json::json!({"last_error": error}).to_string(),
            )
            .unwrap();
            assert_eq!(
                require_publishable_project(&project).unwrap_err(),
                UNVERIFIED
            );
            assert_eq!(require_uploadable_file(&output).unwrap_err(), UNVERIFIED);
            fs::remove_file(&intent).unwrap();
            fs::write(
                &meta,
                serde_json::json!({
                    "pretty_name":"Prior", "fps":30, "upload":{"state":"Failed", "error":error}
                })
                .to_string(),
            )
            .unwrap();
            assert_eq!(require_uploadable_file(&output).unwrap_err(), UNVERIFIED);
        }
        assert_eq!(fs::read(output).unwrap(), b"saved");
    }

    #[test]
    fn saved_track_warnings_merge_across_metadata_and_journal() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let meta = project.join("recording-meta.json");
        let intent = project.join("instant-upload.json");
        let audio = instant_audio::INCOMPLETE_MESSAGE;
        let video = instant_video::INCOMPLETE_MESSAGE;
        fs::write(
            &meta,
            serde_json::json!({
                "pretty_name":"Prior", "error":audio, "upload":{"state":"Failed","error":video}
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(saved_warning(project).unwrap(), Some(AUDIO_VIDEO));
        fs::write(
            &meta,
            serde_json::json!({"pretty_name":"Prior","error":audio}).to_string(),
        )
        .unwrap();
        fs::write(&intent, serde_json::json!({"last_error":video}).to_string()).unwrap();
        assert_eq!(saved_warning(project).unwrap(), Some(AUDIO_VIDEO));
        fs::write(
            &intent,
            br#"{"last_error":"Could not check recorded video: denied"}"#,
        )
        .unwrap();
        assert_eq!(saved_warning(project).unwrap(), Some(audio));
        assert_eq!(merge_warnings(Some(UNVERIFIED), Some(VIDEO)), Some(VIDEO));
        fs::write(&intent, b"invalid").unwrap();
        assert_eq!(saved_warning(project).unwrap(), Some(audio));
    }

    #[test]
    fn malformed_journal_fields_do_not_look_like_older_or_transient_state() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let intent = project.join("instant-upload.json");
        for body in [
            r#"{"last_error":false}"#,
            r#"{"last_error":[]}"#,
            "[]",
            "null",
        ] {
            fs::write(&intent, body).unwrap();
            assert!(require_complete(project).is_err());
        }
        for body in [
            "{}",
            r#"{"last_error":null}"#,
            r#"{"last_error":"timeout"}"#,
            r#"{"last_error":"Recording is still being saved. Try again once saving finishes."}"#,
        ] {
            fs::write(&intent, body).unwrap();
            require_complete(project).unwrap();
        }
    }

    #[test]
    fn pending_projects_reject_sharing_without_blocking_local_finalization() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let content = root.join("content");
        fs::create_dir(&content).unwrap();
        let output = content.join("output.mp4");
        fs::write(&output, b"saved").unwrap();
        for recording in [true, false] {
            fs::write(
                root.join("recording-meta.json"),
                serde_json::json!({"pretty_name":"Pending","recording":recording}).to_string(),
            )
            .unwrap();
            require_complete(root).unwrap();
            assert!(require_uploadable_file(&output).is_err());
        }
        fs::write(
            root.join("recording-meta.json"),
            br#"{"pretty_name":"Healthy","fps":30}"#,
        )
        .unwrap();
        require_uploadable_file(&output).unwrap();
    }

    #[test]
    fn raw_tracks_and_extensionless_projects_are_protected_without_guessing_from_filenames() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path();
        let content = path.join("content");
        fs::create_dir_all(content.join("display")).unwrap();
        fs::create_dir_all(content.join("audio")).unwrap();
        let output = content.join("output.mp4");
        let alias = path.join("share.mp4");
        fs::write(&output, b"saved").unwrap();
        fs::hard_link(&output, &alias).unwrap();
        fs::write(path.join("recording-meta.json"), b"unrelated document").unwrap();
        fs::write(path.join("instant-upload.json"), b"unrelated file").unwrap();
        require_uploadable_file(&output).unwrap();
        require_uploadable_file(&alias).unwrap();
        fs::remove_file(path.join("recording-meta.json")).unwrap();
        fs::remove_file(path.join("instant-upload.json")).unwrap();
        fs::write(content.join(".instant-video-incomplete"), []).unwrap();
        assert!(require_uploadable_file(&alias).is_err());
        for track in ["audio", "display"] {
            let chunk = content.join(track).join("segment_001.m4s");
            fs::write(&chunk, b"raw").unwrap();
            assert!(require_uploadable_file(&chunk).is_err());
            let renamed = path.join(format!("{track}-copy.mp4"));
            fs::hard_link(&chunk, &renamed).unwrap();
            assert!(require_uploadable_file(&renamed).is_err());
            let separate = path.join(format!("{track}-unrelated.mp4"));
            fs::write(&separate, b"raw").unwrap();
            fs::hard_link(&separate, path.join(format!("{track}-other.mp4"))).unwrap();
            require_uploadable_file(&separate).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_alias_through_redirected_content_sees_the_marker_by_the_media() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("take.cap");
        let media = dir.path().join("media");
        let alias = dir.path().join("alias.mp4");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&media).unwrap();
        fs::write(media.join("output.mp4"), b"saved").unwrap();
        std::os::unix::fs::symlink(&media, project.join("content")).unwrap();
        std::os::unix::fs::symlink(project.join("content/output.mp4"), &alias).unwrap();
        require_uploadable_file(&alias).unwrap();
        fs::write(media.join(".instant-audio-incomplete"), []).unwrap();
        assert!(require_uploadable_file(&alias).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bare_upload_and_foreign_writer_before_first_metadata() {
        const CHILD: &str = "CAP_TEST_WRITER_CHECK";
        if let Some(state) = std::env::var_os(CHILD) {
            for relative in ["output.mp4", "display/x.m4s"] {
                require_uploadable_file(Path::new(relative)).unwrap();
            }
            for relative in [
                "take.cap/content/output.mp4",
                "take.cap/content/display/x.m4s",
            ] {
                let result = require_uploadable_file(Path::new(relative));
                if state == "held" {
                    assert!(result.unwrap_err().contains("still being saved"));
                } else {
                    result.unwrap();
                }
            }
            println!("checked both upload spellings");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("unsafe/ordinary/files");
        let project = work.join("take.cap");
        fs::create_dir_all(project.join("content/display")).unwrap();
        fs::create_dir_all(work.join("display")).unwrap();
        fs::write(temp.path().join("unsafe/.recording-locks"), b"unrelated").unwrap();
        for file in ["output.mp4", "display/x.m4s"] {
            fs::write(work.join(file), b"ordinary").unwrap();
            fs::write(project.join("content").join(file), b"current").unwrap();
        }
        let run = |state| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "bare_upload_and_foreign_writer_before_first_metadata",
                    "--nocapture",
                ])
                .env(CHILD, state)
                .env_remove(UPLOAD_SOURCE)
                .current_dir(&work)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("checked both upload spellings")
            );
        };
        let lock = cap_recording::recovery::RecordingLock::acquire(&project).unwrap();
        run("held");
        drop(lock);
        run("released");
        assert!(!project.join("recording-meta.json").exists());
        fs::write(project.join("content/.instant-video-incomplete"), []).unwrap();
        assert!(require_uploadable_file(&project.join("content/output.mp4")).is_err());
    }

    #[test]
    fn late_warning_protects_the_same_output_under_other_names_only() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("capture.cap");
        let content = project.join("content");
        fs::create_dir_all(&content).unwrap();
        let output = content.join("output.mp4");
        let alternate = project.join("alternate.mp4");
        let unrelated = content.join("other.mp4");
        fs::write(&output, b"saved").unwrap();
        fs::hard_link(&output, &alternate).unwrap();
        fs::write(&unrelated, b"other").unwrap();
        require_uploadable_file(&output).unwrap();
        require_uploadable_file(&alternate).unwrap();
        fs::write(content.join(".instant-video-incomplete"), []).unwrap();
        assert!(require_uploadable_file(&output).is_err());
        assert!(require_uploadable_file(&alternate).is_err());
        require_uploadable_file(&unrelated).unwrap();
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.mp4");
            std::os::unix::fs::symlink(&output, &outside).unwrap();
            assert!(require_uploadable_file(&outside).is_err());
            let alias = dir.path().join("alias");
            std::os::unix::fs::symlink(&project, &alias).unwrap();
            assert!(require_uploadable_file(&alias.join("content/output.mp4")).is_err());
        }
    }
}
