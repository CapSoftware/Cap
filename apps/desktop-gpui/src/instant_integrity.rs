use std::{io, path::Path};

use cap_recording::{instant_audio, instant_video};

const UNVERIFIED: &str =
    "Recording integrity could not be checked. The recording was saved locally only.";
const BOTH: &str = "Audio and video are incomplete. The recording was saved locally only.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Loss {
    Audio,
    Video,
    Both,
    Unverified,
}

impl Loss {
    pub(crate) fn salvage_reason(meta: &cap_project::RecordingMeta) -> Option<&str> {
        let cap_project::RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error,
        }) = &meta.inner
        else {
            return None;
        };
        matches!(
            Self::from_message(error),
            Some(Self::Audio | Self::Video | Self::Both)
        )
        .then_some(error.as_str())
    }

    pub(crate) fn from_meta(meta: &cap_project::RecordingMeta) -> Option<Self> {
        let inner = match &meta.inner {
            cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::Failed { error },
            ) => Self::from_message(error),
            _ => None,
        };
        let upload = match &meta.upload {
            Some(cap_project::UploadMeta::Failed { error }) => Self::from_message(error),
            _ => None,
        };
        Self::merge(inner, upload)
    }

    pub(crate) fn merge(first: Option<Self>, second: Option<Self>) -> Option<Self> {
        match (first, second) {
            (Some(Self::Audio), Some(Self::Video)) | (Some(Self::Video), Some(Self::Audio)) => {
                Some(Self::Both)
            }
            (Some(Self::Both), _) | (_, Some(Self::Both)) => Some(Self::Both),
            (Some(Self::Unverified), Some(loss)) => Some(loss),
            (Some(loss), _) => Some(loss),
            (None, loss) => loss,
        }
    }

    pub(crate) fn markers(project: &Path) -> io::Result<Option<Self>> {
        let content = project.join("content");
        match content.symlink_metadata() {
            Ok(meta) => {
                if !meta.is_dir() || meta.file_type().is_symlink() {
                    return Err(io::Error::other("Invalid recording content directory"));
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(io::Error::other("Invalid recording content directory"));
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(Self::from_tracks(
            instant_audio::is_incomplete(project)?,
            instant_video::is_incomplete(project)?,
        ))
    }

    pub(crate) fn for_recovery(project: &Path, meta: &cap_project::RecordingMeta) -> Option<Self> {
        crate::upload::queue::status(project, meta).err()
    }

    const fn from_tracks(audio: bool, video: bool) -> Option<Self> {
        match (audio, video) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::Audio),
            (false, true) => Some(Self::Video),
            (false, false) => None,
        }
    }

    pub(crate) fn from_message(error: &str) -> Option<Self> {
        match error {
            instant_audio::INCOMPLETE_MESSAGE => Some(Self::Audio),
            instant_video::INCOMPLETE_MESSAGE => Some(Self::Video),
            BOTH => Some(Self::Both),
            UNVERIFIED => Some(Self::Unverified),
            other
                if other.starts_with("Could not check recorded video: ")
                    || other.starts_with("Could not check recorded audio: ") =>
            {
                Some(Self::Unverified)
            }
            _ => None,
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Audio => instant_audio::INCOMPLETE_MESSAGE,
            Self::Video => instant_video::INCOMPLETE_MESSAGE,
            Self::Both => BOTH,
            Self::Unverified => UNVERIFIED,
        }
    }

    pub(crate) fn local_warning(self) -> String {
        use crate::i18n::tr;
        match self {
            Self::Audio => tr::main::recovery::local_audio_warning().to_string(),
            Self::Video => tr::main::recovery::local_video_warning().to_string(),
            Self::Both => tr::main::recovery::local_both_warning().to_string(),
            Self::Unverified => tr::main::recovery::local_unverified_warning().to_string(),
        }
    }
}

pub(crate) fn known_error(error: &str) -> bool {
    Loss::from_message(error).is_some()
}

pub(crate) fn require_uploadable(content: &Path) -> Result<(), String> {
    let project = content.parent().ok_or_else(|| UNVERIFIED.to_string())?;
    if let Some(loss) = Loss::markers(project).map_err(|_| UNVERIFIED.to_string())? {
        return Err(loss.message().into());
    }
    Ok(())
}

pub(crate) fn require_finished(content: &Path) -> Result<(), String> {
    instant_video::ensure_finished(content)?;
    require_uploadable(content)
}

pub(crate) fn with_current_link(
    path: std::path::PathBuf,
    link: String,
    cx: &mut gpui::App,
    use_link: impl FnOnce(String, &mut gpui::App) + 'static,
) {
    cx.spawn(async move |cx| {
        let current = cx
            .background_executor()
            .spawn(async move {
                let meta = cap_project::RecordingMeta::load_for_project(&path).ok()?;
                crate::upload::require_recording_uploadable(&path, &meta).ok()?;
                meta.sharing.map(|sharing| sharing.link)
            })
            .await;
        if current.as_ref() == Some(&link) {
            cx.update(|cx| use_link(link, cx));
        }
    })
    .detach();
}

pub(crate) fn open_link(path: &Path, link: &str, cx: &mut gpui::App) {
    with_current_link(path.to_path_buf(), link.to_string(), cx, |link, cx| {
        cx.open_url(&link)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inaccessible_marker_paths_refuse_publication() {
        let dir = tempfile::tempdir().unwrap();
        let content = dir.path().join("content");
        std::fs::write(&content, b"not a directory").unwrap();
        assert!(Loss::markers(dir.path()).is_err());
        assert_eq!(require_uploadable(&content).unwrap_err(), UNVERIFIED);
        assert_eq!(std::fs::read(content).unwrap(), b"not a directory");
        for message in [
            "Could not check recorded video: denied",
            "Could not check recorded audio: io",
        ] {
            assert_eq!(Loss::from_message(message), Some(Loss::Unverified));
        }
        assert!(!known_error(
            "Recording is still being saved. Try again once saving finishes."
        ));
    }

    #[test]
    fn separate_markers_and_saved_errors_block_reopening() {
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        std::fs::create_dir(&content).unwrap();
        assert_eq!(Loss::markers(project.path()).unwrap(), None);
        require_uploadable(&content).unwrap();
        let video = content.join(".instant-video-incomplete");
        let audio = content.join(".instant-audio-incomplete");
        for (path, expected) in [(&video, Loss::Video), (&audio, Loss::Both)] {
            std::fs::write(path, []).unwrap();
            assert_eq!(Loss::markers(project.path()).unwrap(), Some(expected));
            assert_eq!(
                require_uploadable(&content).unwrap_err(),
                expected.message()
            );
            assert_eq!(Loss::from_message(expected.message()), Some(expected));
        }
        std::fs::remove_file(video).unwrap();
        assert_eq!(Loss::markers(project.path()).unwrap(), Some(Loss::Audio));
        assert!(require_uploadable(&content).is_err());
        assert!(!known_error("other failure"));
    }
}
