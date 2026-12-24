use super::instant_warning::InstantWarning;
use std::{io, path::Path};

const MARKER: &str = ".instant-video-incomplete";
pub const INCOMPLETE_MESSAGE: &str = "Video is incomplete. The recording was saved locally only.";

static WARNING: InstantWarning = InstantWarning::new("video", MARKER);

#[cfg(any(target_os = "macos", test))]
pub(crate) fn mark_incomplete(content: &Path) -> io::Result<()> {
    WARNING.mark_incomplete(content)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn report_incomplete(content: &Path) {
    #[cfg(target_os = "macos")]
    WARNING.persist_with_guard(content, mark_incomplete, active::warning_pin(content));
    #[cfg(not(target_os = "macos"))]
    WARNING.persist_warning(content, mark_incomplete);
}

pub fn is_incomplete(project: &Path) -> io::Result<bool> {
    WARNING.has_marker(&project.join("content"))
}

pub fn require_uploadable(content: &Path) -> Result<(), String> {
    if WARNING
        .has_marker(content)
        .map_err(|error| format!("Could not check recorded video: {error}"))?
    {
        return Err(INCOMPLETE_MESSAGE.into());
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) use active::Writer;
#[cfg(target_os = "macos")]
pub(crate) use active::writer_active;

#[cfg(any(target_os = "macos", test))]
mod active {
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex, MutexGuard},
    };

    struct Registration {
        content: PathBuf,
        #[cfg(target_os = "macos")]
        pin: Option<crate::recovery::WriterPin>,
    }

    static WRITERS: Mutex<Vec<Arc<Registration>>> = Mutex::new(Vec::new());

    fn writers() -> MutexGuard<'static, Vec<Arc<Registration>>> {
        WRITERS.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn warning_pin(content: &Path) -> Option<crate::recovery::WriterPin> {
        writers()
            .iter()
            .find(|entry| entry.content == content)
            .and_then(|entry| entry.pin.clone())
    }

    pub(crate) struct Writer(Arc<Registration>);

    impl Writer {
        pub(crate) fn register(content: &Path) -> Self {
            let content = content
                .canonicalize()
                .unwrap_or_else(|_| content.to_owned());
            let entry = Arc::new(Registration {
                #[cfg(target_os = "macos")]
                pin: content
                    .parent()
                    .and_then(crate::recovery::WriterPin::retain),
                content,
            });
            writers().push(entry.clone());
            Self(entry)
        }

        pub(crate) fn content(&self) -> &Path {
            &self.0.content
        }
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            let mut paths = writers();
            if let Some(index) = paths.iter().position(|entry| Arc::ptr_eq(entry, &self.0)) {
                paths.swap_remove(index);
            }
        }
    }

    pub(crate) fn writer_active(content: &Path) -> Result<bool, String> {
        check_writer(content, cfg!(target_os = "macos"))
    }

    fn check_writer(content: &Path, check_project: bool) -> Result<bool, String> {
        if !check_project && writers().is_empty() {
            return Ok(false);
        }
        let content = if content.as_os_str().is_empty() {
            Path::new(".")
        } else {
            content
        };
        let path = content
            .canonicalize()
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound
                    && content.file_name().is_some_and(|name| name == "content")
                    && let Some(project) = content.parent()
                    && content
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                {
                    return project.canonicalize().map(|root| root.join("content"));
                }
                Err(error)
            })
            .map_err(|error| format!("Could not check the video writer: {error}"))?;
        if writers()
            .iter()
            .any(|writer| writer.content == path || writer.content == content)
        {
            return Ok(true);
        }
        #[cfg(target_os = "macos")]
        if check_project && let Some(project) = path.parent() {
            return crate::recovery::writer_elsewhere(project)
                .map_err(|error| format!("Could not check the video writer: {error}"));
        }
        Ok(false)
    }

    pub fn ensure_finished(content: &Path) -> Result<(), String> {
        ensure_idle(writer_active(content)?)
    }

    pub fn ensure_local_finished(content: &Path) -> Result<(), String> {
        ensure_idle(check_writer(content, false)?)
    }

    fn ensure_idle(busy: bool) -> Result<(), String> {
        if busy {
            return Err("Recording is still being saved. Try again once saving finishes.".into());
        }
        Ok(())
    }
}

#[cfg(any(target_os = "macos", test))]
pub use active::{ensure_finished, ensure_local_finished};

#[cfg(not(any(target_os = "macos", test)))]
pub fn ensure_finished(_content: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(not(any(target_os = "macos", test)))]
pub use ensure_finished as ensure_local_finished;

#[cfg(test)]
mod tests {
    use super::*;
    use cap_enc_ffmpeg::segmented_stream::SegmentMediaType;
    use std::{fs, sync::mpsc, time::Duration};

    #[test]
    fn detached_video_writer_holds_replay_without_reporting_failure() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        let writer = Writer::register(&content);
        let other = Writer::register(&content);
        assert_eq!(content.canonicalize().unwrap(), writer.content());
        assert!(ensure_finished(&content).is_err());
        assert!(ensure_finished(project.path()).is_ok());
        assert!(!is_incomplete(project.path()).unwrap());
        drop(other);
        assert!(ensure_finished(&content).is_err());
        drop(writer);
        assert!(ensure_finished(&content).is_ok());
        assert!(!is_incomplete(project.path()).unwrap());
    }

    #[test]
    fn instant_writer_local_relative_path_checks_active_writers() {
        let current = Path::new(".");
        let relative = Path::new("output.mp4").parent().unwrap();
        let writer = Writer::register(current);
        assert_eq!(
            ensure_local_finished(relative),
            ensure_local_finished(current)
        );
        assert!(ensure_local_finished(relative).is_err());
        drop(writer);
        assert!(ensure_local_finished(relative).is_ok());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn instant_writer_local_checks_ignore_unrelated_project_locks() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("test.cap");
        let content = project.join("content");
        fs::create_dir_all(&content).unwrap();
        let invalid = root.path().join(".recording-locks");
        fs::write(&invalid, b"unrelated").unwrap();
        assert!(ensure_finished(&content).is_err());
        assert!(ensure_local_finished(&content).is_ok());
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&content, &alias).unwrap();
        let writer = Writer::register(&content);
        assert!(ensure_local_finished(&alias).is_err());
        drop(writer);
        assert!(ensure_local_finished(&alias).is_ok());
        assert_eq!(fs::read(invalid).unwrap(), b"unrelated");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn instant_writer_pin_does_not_hide_an_older_metadata_only_project() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("legacy.cap");
        fs::create_dir(&project).unwrap();
        let content = project.join("content");
        assert!(ensure_finished(&content).is_ok());
        assert!(!content.exists());
        assert!(!root.path().join(".recording-locks").exists());
        std::os::unix::fs::symlink(root.path().join("missing"), &content).unwrap();
        assert!(ensure_finished(&content).is_err());
        assert!(content.is_symlink());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn instant_writer_pin_survives_a_slow_warning_after_the_encoder_exits() {
        use crate::recovery::RecordingLock;

        struct Notify(Option<crate::recovery::WriterPin>, mpsc::Sender<()>);
        impl Drop for Notify {
            fn drop(&mut self) {
                drop(self.0.take());
                let _ = self.1.send(());
            }
        }

        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        let owner = RecordingLock::acquire(project.path()).unwrap();
        let writer = Writer::register(&content);
        let (release, wait) = mpsc::channel();
        let (done, released) = mpsc::channel();
        let pin = active::warning_pin(writer.content()).unwrap();
        WARNING.persist_with_guard(
            writer.content(),
            move |path| {
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
                mark_incomplete(path)
            },
            Notify(Some(pin), done),
        );
        drop(owner);
        drop(writer);
        assert!(RecordingLock::acquire(project.path()).is_err());
        assert!(!content.join(MARKER).exists());
        release.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(content.join(MARKER).is_file());
        drop(RecordingLock::acquire(project.path()).unwrap());
    }

    #[test]
    fn pending_video_blocks_both_tracks_without_masking_audio() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        for track in ["display", "audio"] {
            fs::create_dir_all(content.join(track)).unwrap();
        }
        let (release, wait) = mpsc::channel();
        let (done, written) = mpsc::channel();
        WARNING.persist_warning(&content, move |path| {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            mark_incomplete(path)?;
            done.send(()).unwrap();
            Ok(())
        });
        assert!(!content.join(MARKER).exists());
        assert!(is_incomplete(project.path()).unwrap());
        assert!(!crate::instant_audio::is_incomplete(project.path()).unwrap());
        assert_eq!(
            crate::upload_resume::collect_segment_events(project.path(), false).unwrap_err(),
            INCOMPLETE_MESSAGE
        );
        for (name, kind) in [
            ("display", SegmentMediaType::Video),
            ("audio", SegmentMediaType::Audio),
        ] {
            assert_eq!(
                crate::upload_resume::seal_interrupted_track(&content.join(name), kind)
                    .unwrap_err(),
                INCOMPLETE_MESSAGE
            );
        }
        #[cfg(unix)]
        {
            let alias = project.path().join("alias");
            std::os::unix::fs::symlink(&content, &alias).unwrap();
            assert_eq!(require_uploadable(&alias).unwrap_err(), INCOMPLETE_MESSAGE);
        }
        crate::instant_audio::report_incomplete(&content);
        assert!(crate::instant_audio::is_incomplete(project.path()).unwrap());
        assert!(!content.join(MARKER).exists());
        release.send(()).unwrap();
        written.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(content.join(MARKER).is_file());
        assert_eq!(
            require_uploadable(&content).unwrap_err(),
            INCOMPLETE_MESSAGE
        );
        assert_eq!(
            crate::instant_audio::require_uploadable(&content).unwrap_err(),
            crate::instant_audio::INCOMPLETE_MESSAGE
        );
    }

    #[test]
    fn failed_video_warning_remains_blocked_until_retried() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        WARNING.persist_warning(&content, |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert!(!content.join(MARKER).exists());
        assert_eq!(
            require_uploadable(&content).unwrap_err(),
            INCOMPLETE_MESSAGE
        );
        crate::instant_audio::require_uploadable(&content).unwrap();
        report_incomplete(&content);
        assert!(content.join(MARKER).is_file());
        assert!(is_incomplete(project.path()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn video_inspection_errors_block_upload() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::write(&content, b"not a directory").unwrap();
        assert!(is_incomplete(project.path()).is_err());
        assert!(require_uploadable(&content).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_warning_is_neither_followed_nor_replaced() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        let path = content.join(MARKER);
        let missing = project.path().join("unrelated");
        std::os::unix::fs::symlink(&missing, &path).unwrap();
        assert_eq!(
            require_uploadable(&content).unwrap_err(),
            INCOMPLETE_MESSAGE
        );
        mark_incomplete(&content).unwrap();
        assert_eq!(fs::read_link(path).unwrap(), missing);
        assert!(!missing.exists());
    }
}
