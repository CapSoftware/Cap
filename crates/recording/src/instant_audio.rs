use super::instant_warning::InstantWarning;
use std::{io, path::Path};

const MARKER: &str = ".instant-audio-incomplete";
pub const INCOMPLETE_MESSAGE: &str = "Audio is incomplete. The recording was saved locally only.";

static WARNING: InstantWarning = InstantWarning::new("audio", MARKER);

pub(crate) fn mark_incomplete(content: &Path) -> io::Result<()> {
    WARNING.mark_incomplete(content)
}

pub(crate) fn report_incomplete(content: &Path) {
    WARNING.persist_warning(content, mark_incomplete);
}

pub fn is_incomplete(project: &Path) -> io::Result<bool> {
    WARNING.has_marker(&project.join("content"))
}

pub fn require_uploadable(content: &Path) -> Result<(), String> {
    if WARNING
        .has_marker(content)
        .map_err(|error| format!("Could not check recorded audio: {error}"))?
    {
        return Err(INCOMPLETE_MESSAGE.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::mpsc, time::Duration};

    #[test]
    fn failed_warning_stays_blocked_and_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let content = dir.path().join("content");
        fs::create_dir(&content).unwrap();
        WARNING.persist_warning(&content, |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert!(require_uploadable(&content).is_err());
        assert!(!content.join(MARKER).exists());
        report_incomplete(&content);
        assert!(content.join(MARKER).is_file());
    }

    #[test]
    fn stalled_warning_blocks_replay_until_the_disk_marker_takes_over() {
        let dir = tempfile::tempdir().unwrap();
        let content = dir.path().join("content");
        fs::create_dir(&content).unwrap();
        let (release, stalled) = mpsc::channel();
        let (done, written) = mpsc::channel();
        WARNING.persist_warning(&content, move |path| {
            stalled.recv_timeout(Duration::from_secs(5)).unwrap();
            mark_incomplete(path)?;
            done.send(()).unwrap();
            Ok(())
        });
        assert!(!content.join(MARKER).exists());
        assert!(require_uploadable(&content).is_err());
        assert!(is_incomplete(dir.path()).unwrap());
        #[cfg(unix)]
        {
            let alias = dir.path().join("link");
            std::os::unix::fs::symlink(&content, &alias).unwrap();
            assert_eq!(require_uploadable(&alias).unwrap_err(), INCOMPLETE_MESSAGE);
        }
        release.send(()).unwrap();
        written.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(content.join(MARKER).is_file());
        assert!(require_uploadable(&content).is_err());
    }
}
