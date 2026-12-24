use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, mpsc},
    time::Duration,
};

type WriteMarker = Box<dyn FnOnce(&Path) -> io::Result<()> + Send>;

enum WarningState {
    Saving(Option<WriteMarker>),
    Failed,
    Alias(PathBuf),
}

pub(super) struct InstantWarning {
    medium: &'static str,
    marker: &'static str,
    pending: LazyLock<Mutex<HashMap<PathBuf, WarningState>>>,
}

impl InstantWarning {
    pub(super) const fn new(medium: &'static str, marker: &'static str) -> Self {
        Self {
            medium,
            marker,
            pending: LazyLock::new(Mutex::default),
        }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, WarningState>> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn project(content: &Path) -> Option<&Path> {
        content
            .parent()
            .filter(|_| content.file_name().is_some_and(|name| name == "content"))
    }

    pub(super) fn mark_incomplete(&self, content: &Path) -> io::Result<()> {
        if let Err(error) = self.write_marker(content) {
            let Some(project) = Self::project(content) else {
                return Err(error);
            };
            if !content
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir())
            {
                return Err(error);
            }
            // A detached writer can report loss after the client has already saved its journal.
            self.write_marker(project)?;
        }
        Ok(())
    }

    fn write_marker(&self, folder: &Path) -> io::Result<()> {
        match fs::File::create_new(folder.join(self.marker)) {
            Ok(file) => file.sync_all()?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        #[cfg(unix)]
        fs::File::open(folder)?.sync_all()?;
        Ok(())
    }

    pub(super) fn persist_warning(
        &'static self,
        content: &Path,
        write: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
    ) {
        self.persist_with_guard(content, write, ());
    }

    pub(super) fn persist_with_guard(
        &'static self,
        content: &Path,
        write: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
        guard: impl Send + 'static,
    ) {
        let mut pending = self.pending();
        let fallback = match pending.get(content) {
            Some(WarningState::Alias(path)) => Some(path.clone()),
            _ => None,
        };
        if let Some(WarningState::Saving(retry)) = pending.get_mut(content) {
            *retry = Some(Box::new(write));
            return;
        }
        let target = content.to_owned();
        pending.insert(target.clone(), WarningState::Saving(None));
        drop(pending);

        let content = target.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name(format!("instant-{}-warning", self.medium))
            .spawn(move || {
                self.save(content, fallback, Box::new(write));
                let _ = tx.send(());
                drop(guard);
            });
        if let Err(error) = worker {
            self.pending().insert(target, WarningState::Failed);
            tracing::error!(%error, "Could not start the {} warning writer", self.medium);
            return;
        }
        let _ = rx.recv_timeout(Duration::from_millis(100));
    }

    fn save(&self, mut content: PathBuf, fallback: Option<PathBuf>, mut write: WriteMarker) {
        // Resolve only on this worker, before the volume can stall during the write.
        // An upload on another volume must never probe this recording's path.
        let resolved = match fs::canonicalize(&content) {
            Ok(path) => Some(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => fallback,
            Err(_) => None,
        };
        if let Some(path) = resolved
            && path != content
        {
            let mut pending = self.pending();
            let state = pending.insert(content, WarningState::Alias(path.clone()));
            if let Some(WarningState::Saving(retry)) = pending.get_mut(&path) {
                *retry = Some(write);
                return;
            }
            pending.insert(path.clone(), state.unwrap_or(WarningState::Saving(None)));
            content = path;
        }
        loop {
            match write(&content) {
                Ok(()) => {
                    let mut pending = self.pending();
                    pending.remove(&content);
                    pending.retain(
                        |_, state| !matches!(state, WarningState::Alias(path) if path == &content),
                    );
                    return;
                }
                Err(error) => {
                    tracing::error!(%error, "Could not save the incomplete {} warning", self.medium);
                    let mut pending = self.pending();
                    if let Some(WarningState::Saving(retry)) = pending.get_mut(&content)
                        && let Some(next) = retry.take()
                    {
                        write = next;
                        continue;
                    }
                    pending.insert(content, WarningState::Failed);
                    return;
                }
            }
        }
    }

    pub(super) fn has_marker(&self, content: &Path) -> io::Result<bool> {
        let pending = self.pending();
        if pending.contains_key(content) {
            return Ok(true);
        }
        let check_alias = !pending.is_empty();
        drop(pending);
        if check_alias {
            match fs::canonicalize(content) {
                Ok(path) if self.pending().contains_key(&path) => return Ok(true),
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        if self.marker_in(content)? {
            return Ok(true);
        }
        if let Some(project) = Self::project(content)
            && (self.marker_in(project)?
                || crate::recovery::recovered_output_omits(project, self.medium)?)
        {
            return Ok(true);
        }
        if content.is_symlink()
            && let Ok(path) = content.canonicalize()
            && let Some(project) = Self::project(&path)
        {
            return Ok(self.marker_in(project)?
                || crate::recovery::recovered_output_omits(project, self.medium)?);
        }
        Ok(false)
    }

    fn marker_in(&self, folder: &Path) -> io::Result<bool> {
        match fs::symlink_metadata(folder.join(self.marker)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = ".instant-video-incomplete";

    #[cfg(unix)]
    #[test]
    fn read_only_content_preserves_late_track_warnings_for_a_fresh_reader() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        static AUDIO: InstantWarning = InstantWarning::new("audio", ".instant-audio-incomplete");
        static VIDEO: InstantWarning = InstantWarning::new("video", MARKER);
        for warning in [&AUDIO, &VIDEO] {
            let project = tempfile::tempdir().unwrap();
            let content = project.path().join("content");
            let alias = project.path().join("alias");
            fs::create_dir(&content).unwrap();
            symlink(&content, &alias).unwrap();
            let journal = project.path().join("instant-upload.json");
            fs::write(&journal, b"saved").unwrap();
            let original = content.metadata().unwrap().permissions();
            fs::set_permissions(&content, fs::Permissions::from_mode(0o555)).unwrap();
            let denied = fs::File::create_new(content.join("probe"))
                .is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied);
            if !denied {
                fs::set_permissions(&content, original).unwrap();
                return;
            }
            let restarted = InstantWarning::new(warning.medium, warning.marker);
            assert!(!restarted.has_marker(&content).unwrap());
            let (sent, received) = mpsc::channel();
            warning.persist_warning(&content, move |path| {
                let result = warning.mark_incomplete(path);
                sent.send(result.is_ok()).unwrap();
                result
            });
            let persisted = received.recv_timeout(Duration::from_secs(3)).unwrap();
            fs::set_permissions(&content, original).unwrap();
            assert!(warning.has_marker(&content).unwrap());
            assert!(
                restarted.has_marker(&content).unwrap(),
                "fresh reader missed the {} warning",
                warning.medium
            );
            assert!(restarted.has_marker(&alias).unwrap());
            assert!(persisted);
            assert!(project.path().join(warning.marker).is_file());
            assert!(!content.join(warning.marker).try_exists().unwrap());
            assert_eq!(fs::read(&journal).unwrap(), b"saved");
            let clean = project.path().join("clean");
            fs::create_dir(&clean).unwrap();
            assert!(!restarted.has_marker(&clean).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn fallback_warning_does_not_follow_a_link_or_mark_a_clean_project() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        let warning = InstantWarning::new("video", MARKER);
        let destination = project.path().join("outside");
        assert!(!warning.has_marker(&content).unwrap());
        std::os::unix::fs::symlink(&destination, project.path().join(MARKER)).unwrap();
        warning.write_marker(project.path()).unwrap();
        assert!(!destination.exists());
        assert!(warning.has_marker(&content).unwrap());
        fs::remove_file(project.path().join(MARKER)).unwrap();
        warning.mark_incomplete(&content).unwrap();
        assert!(content.join(MARKER).is_file());
        assert!(!project.path().join(MARKER).exists());
    }

    #[test]
    fn second_report_before_a_write_failure_survives_restart() {
        static WARNING: InstantWarning = InstantWarning::new("video", MARKER);
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        let (release, blocked) = mpsc::channel();
        let (sent, done) = mpsc::channel();
        WARNING.persist_warning(&content, move |_| {
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Err(io::ErrorKind::PermissionDenied.into())
        });
        WARNING.persist_warning(&content, move |path| {
            WARNING.mark_incomplete(path)?;
            sent.send(()).unwrap();
            Ok(())
        });
        let restarted = InstantWarning::new("video", MARKER);
        assert!(WARNING.has_marker(&content).unwrap());
        assert!(!restarted.has_marker(&content).unwrap());
        assert!(!WARNING.has_marker(project.path()).unwrap());
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(restarted.has_marker(&content).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn unresolved_alias_after_failure_keeps_target_blocked_and_retryable() {
        static WARNING: InstantWarning = InstantWarning::new("video", MARKER);
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        fs::create_dir(&content).unwrap();
        let link = project.path().join("alias");
        std::os::unix::fs::symlink(&content, &link).unwrap();
        WARNING.persist_warning(&link, |_| Err(io::ErrorKind::PermissionDenied.into()));
        fs::remove_file(&link).unwrap();
        let restarted = InstantWarning::new("video", MARKER);
        assert!(WARNING.has_marker(&content).unwrap());
        assert!(!restarted.has_marker(&content).unwrap());
        assert!(!WARNING.has_marker(project.path()).unwrap());
        WARNING.persist_warning(&link, |path| WARNING.mark_incomplete(path));
        assert!(restarted.has_marker(&content).unwrap());
        assert!(!WARNING.has_marker(&link).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn retargeted_alias_never_redirects_a_new_warning_to_the_old_recording() {
        static WARNING: InstantWarning = InstantWarning::new("video", MARKER);
        let project = tempfile::tempdir().unwrap();
        let first = project.path().join("first");
        let second = project.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let link = project.path().join("alias");
        std::os::unix::fs::symlink(&first, &link).unwrap();
        WARNING.persist_warning(&link, |_| Err(io::ErrorKind::PermissionDenied.into()));
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        WARNING.persist_warning(&link, |path| WARNING.mark_incomplete(path));
        let restarted = InstantWarning::new("video", MARKER);
        assert!(WARNING.has_marker(&first).unwrap());
        assert!(!restarted.has_marker(&first).unwrap());
        assert!(restarted.has_marker(&second).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_second_destination_does_not_wait_for_a_stalled_marker_on_the_first() {
        static WARNING: InstantWarning = InstantWarning::new("video", MARKER);
        let project = tempfile::tempdir().unwrap();
        let first = project.path().join("first");
        let second = project.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let link = project.path().join("alias");
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let (entered, ready) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let (sent, done) = mpsc::channel();
        WARNING.persist_warning(&link, move |path| {
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            WARNING.mark_incomplete(path)?;
            sent.send(()).unwrap();
            Ok(())
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        WARNING.persist_warning(&link, |path| WARNING.mark_incomplete(path));
        let restarted = InstantWarning::new("video", MARKER);
        assert!(restarted.has_marker(&second).unwrap());
        assert!(!restarted.has_marker(&first).unwrap());
        resume.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(restarted.has_marker(&first).unwrap());
    }
}
