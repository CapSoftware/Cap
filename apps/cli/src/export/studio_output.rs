use std::{
    fs::{self, File, Metadata},
    io,
    path::{Path, PathBuf},
};

use cap_project::{BackgroundSource, ProjectConfiguration, RecordingMeta, StudioRecordingMeta};

pub(super) struct StudioOutput {
    destination: PathBuf,
    directory: tempfile::TempDir,
    staged: PathBuf,
    existing: Option<Existing>,
    eager_mp4: bool,
}

impl StudioOutput {
    pub(super) fn new(
        meta: &RecordingMeta,
        config: &ProjectConfiguration,
        output: Option<PathBuf>,
        extension: &str,
    ) -> Result<Self, String> {
        let mut destination = output.unwrap_or_else(|| meta.output_path());
        let mp4_path = destination.extension().is_some_and(|ext| ext == "mp4");
        if !destination.set_extension(extension) {
            return Err("A Studio export needs an output file name".into());
        }
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let error = |e| format!("Cannot prepare export to {}: {e}", destination.display());
        fs::create_dir_all(parent).map_err(error)?;
        let existing = Existing::open(&destination).map_err(error)?;
        if existing.is_some() {
            protect_sources(meta, config, &destination)?;
        }

        let mut builder = tempfile::Builder::new();
        builder.prefix(".cap-export-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let directory = builder.tempdir_in(parent).map_err(error)?;
        #[cfg(target_os = "macos")]
        if existing.is_some() {
            set_mac_access(&File::open(directory.path()).map_err(error)?, None).map_err(error)?;
        }
        let staged = directory.path().join("render").with_extension(extension);
        let eager_mp4 = extension == "mp4" && (!mp4_path || existing.is_some());
        Ok(Self {
            destination,
            directory,
            staged,
            existing,
            eager_mp4,
        })
    }

    pub(super) fn render_path(&self) -> PathBuf {
        // Only an absent .mp4 enables streaming audio. The encoder adds the extension
        // after preparation, so keep the eager path for existing or renamed outputs.
        if self.eager_mp4 {
            self.directory.path().join("render")
        } else {
            self.staged.clone()
        }
    }

    pub(super) fn publish(
        self,
        rendered_path: PathBuf,
        rendered: u32,
        total: u32,
    ) -> Result<PathBuf, String> {
        if rendered == 0 {
            return Err(format!(
                "Export rendered 0 of {total} frames; the recording may be unplayable. No output written."
            ));
        }
        if rendered_path != self.staged
            || !self
                .staged
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Err("Export did not produce a non-empty video file".into());
        }
        let destination = self.destination;
        let error = |e| format!("Could not publish export to {}: {e}", destination.display());
        if let Some(existing) = self.existing {
            let current = Existing::open(&destination).map_err(error)?;
            if !current
                .as_ref()
                .is_some_and(|current| existing.unchanged(current))
            {
                return Err(format!(
                    "Export destination changed during rendering: {}",
                    destination.display()
                ));
            }
            drop(current);
            #[cfg(unix)]
            {
                existing.copy_permissions(&self.staged).map_err(error)?;
                fs::rename(&self.staged, &destination).map_err(error)?;
            }
            #[cfg(windows)]
            {
                drop(existing);
                replace_windows(&destination, &self.staged, self.directory)?;
            }
        } else {
            cap_export::mp4::persist_without_replacing(
                tempfile::TempPath::from_path(self.staged),
                &destination,
            )
            .map_err(|e| error(e.error))?;
        }
        Ok(destination)
    }
}

#[cfg(target_os = "macos")]
fn set_mac_access(file: &File, original: Option<&File>) -> io::Result<()> {
    use std::{ffi::c_void, os::fd::AsRawFd};
    unsafe extern "C" {
        fn acl_init(count: libc::c_int) -> *mut c_void;
        fn acl_get_fd(fd: libc::c_int) -> *mut c_void;
        fn acl_set_fd(fd: libc::c_int, acl: *mut c_void) -> libc::c_int;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }
    // COPYFILE_ACL merges inherited grants. Keep the render directory private
    // and set the exact original ACL, including any inherited entries, on publish.
    let mut acl = std::ptr::null_mut();
    if let Some(original) = original {
        acl = unsafe { acl_get_fd(original.as_raw_fd()) };
        if acl.is_null() {
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP)) {
                return Err(error);
            }
        }
    }
    let empty = acl.is_null();
    if empty {
        acl = unsafe { acl_init(0) };
        if acl.is_null() {
            return Err(io::Error::last_os_error());
        }
    }
    let result = unsafe { acl_set_fd(file.as_raw_fd(), acl) };
    let error = (result != 0).then(io::Error::last_os_error);
    unsafe { acl_free(acl) };
    match error {
        Some(e) if !empty || e.raw_os_error() != Some(libc::ENOTSUP) => Err(e),
        _ => Ok(()),
    }
}

fn protect_sources(
    meta: &RecordingMeta,
    config: &ProjectConfiguration,
    destination: &Path,
) -> Result<(), String> {
    let check = |source: &Path| match crate::file_identity::is_same_file(source, destination) {
        Ok(false) => Ok(()),
        Ok(true) => Err(format!(
            "Cannot overwrite recording media at {}",
            destination.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Cannot check recording media {}: {e}",
            source.display()
        )),
    };
    let segment = |display: &cap_project::VideoMeta, camera: Option<&cap_project::VideoMeta>| {
        let display = meta.path(&display.path);
        check(&display)?;
        check(&cap_rendering::source_video_path(&display))?;
        if let Some(camera) = camera {
            check(&meta.path(&camera.path))?;
        }
        Ok::<_, String>(())
    };
    match meta.studio_meta().ok_or("Missing Studio metadata")? {
        StudioRecordingMeta::SingleSegment { segment: clip } => {
            segment(&clip.display, clip.camera.as_ref())?;
            if let Some(audio) = &clip.audio {
                check(&meta.path(&audio.path))?;
            }
        }
        StudioRecordingMeta::MultipleSegments { inner } => {
            for clip in &inner.segments {
                segment(&clip.display, clip.camera.as_ref())?;
                for audio in clip.mic.iter().chain(&clip.system_audio) {
                    check(&meta.path(&audio.path))?;
                }
            }
        }
    }
    let background = |source: &BackgroundSource| {
        if let BackgroundSource::Image { path: Some(path) }
        | BackgroundSource::Wallpaper { path: Some(path) } = source
        {
            check(&meta.project_path.join(path))?;
        }
        Ok::<_, String>(())
    };
    background(&config.background.source)?;
    if let Some(timeline) = &config.timeline {
        for image in &timeline.image_segments {
            check(&meta.project_path.join(&image.path))?;
        }
        for audio in &timeline.audio_segments {
            check(&meta.project_path.join(&audio.path))?;
        }
        for style in &timeline.style_segments {
            if let Some(bg) = &style.overrides.background {
                background(&bg.source)?;
            }
        }
    }
    Ok(())
}

struct Existing {
    metadata: Metadata,
    #[cfg(unix)]
    file: File,
    #[cfg(windows)]
    identity: same_file::Handle,
}

impl Existing {
    fn open(path: &Path) -> io::Result<Option<Self>> {
        let metadata = match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        if !metadata.is_file() || metadata.permissions().readonly() {
            return Err(io::Error::other(
                "Expected a writable regular file, not a link, directory or read-only file",
            ));
        }
        let mut options = File::options();
        options.write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(path)?;
        Ok(Some(Self {
            metadata: file.metadata()?,
            #[cfg(unix)]
            file,
            #[cfg(windows)]
            identity: same_file::Handle::from_file(file)?,
        }))
    }

    fn unchanged(&self, other: &Self) -> bool {
        #[cfg(unix)]
        let same = {
            use std::os::unix::fs::MetadataExt;
            self.metadata.dev() == other.metadata.dev()
                && self.metadata.ino() == other.metadata.ino()
        };
        #[cfg(windows)]
        let same = self.identity == other.identity;
        same && self.metadata.len() == other.metadata.len()
            && self.metadata.modified().ok() == other.metadata.modified().ok()
            && self.metadata.permissions() == other.metadata.permissions()
    }

    #[cfg(unix)]
    fn copy_permissions(&self, staged: &Path) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;
        let replacement = File::options().write(true).open(staged)?;
        let metadata = replacement.metadata()?;
        if self.metadata.uid() != metadata.uid()
            || self.metadata.gid() != metadata.gid()
            || self.metadata.mode() & 0o7000 != 0
        {
            return Err(io::Error::other(
                "Cannot preserve the existing file owner and group",
            ));
        }
        replacement.set_permissions(self.metadata.permissions())?;
        #[cfg(target_os = "macos")]
        set_mac_access(&replacement, Some(&self.file))?;
        #[cfg(target_os = "linux")]
        for file in [&self.file, &replacement] {
            let size = unsafe {
                libc::fgetxattr(
                    file.as_raw_fd(),
                    c"system.posix_acl_access".as_ptr(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if size >= 0 {
                return Err(io::Error::other(
                    "Cannot safely replace an export with a custom access control list",
                ));
            }
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn replace_windows(
    destination: &Path,
    staged: &Path,
    directory: tempfile::TempDir,
) -> Result<(), String> {
    use windows::{
        Win32::Storage::FileSystem::{REPLACE_FILE_FLAGS, ReplaceFileW},
        core::HSTRING,
    };
    let backup = directory.path().join("previous");
    // ReplaceFileW carries over the destination DACL. A late failure can leave
    // the original under the backup name, which must survive directory cleanup.
    if let Err(error) = unsafe {
        ReplaceFileW(
            &HSTRING::from(destination),
            &HSTRING::from(staged),
            &HSTRING::from(backup.as_path()),
            REPLACE_FILE_FLAGS(0),
            None,
            None,
        )
    } {
        if !matches!(backup.try_exists(), Ok(false)) {
            let _ = directory.keep();
            return Err(format!(
                "Could not replace {}: {error}. Original retained at {}",
                destination.display(),
                backup.display()
            ));
        }
        return Err(format!(
            "Could not replace {}: {error}",
            destination.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project() -> (tempfile::TempDir, RecordingMeta) {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("recording-meta.json"),
            json!({"pretty_name":"Export", "segments":[
                {"display":{"path":"display.mp4","fps":30},"mic":{"path":"voice.mp4"},"system_audio":{"path":"system.mp4"}},
                {"display":{"path":"second.mp4","fps":30},"camera":{"path":"camera.mp4","fps":30}}
            ]})
            .to_string(),
        )
        .unwrap();
        let meta = RecordingMeta::load_for_project(root.path()).unwrap();
        (root, meta)
    }

    #[test]
    fn failed_studio_exports_discard_only_their_private_render() {
        let (root, meta) = project();
        for extension in ["mp4", "mov", "gif"] {
            for requested in [None, Some(root.path().join("explicit.old"))] {
                let destination = requested
                    .clone()
                    .unwrap_or_else(|| meta.output_path())
                    .with_extension(extension);
                for previous in [None, Some(b"keep me".as_slice())] {
                    if let Some(bytes) = previous {
                        fs::write(&destination, bytes).unwrap();
                    }
                    let output = StudioOutput::new(
                        &meta,
                        &ProjectConfiguration::default(),
                        requested.clone(),
                        extension,
                    )
                    .unwrap();
                    let directory = output.directory.path().to_owned();
                    let staged = output.render_path().with_extension(extension);
                    fs::write(&staged, b"partial").unwrap();
                    assert_eq!(fs::read(&destination).ok().as_deref(), previous);
                    drop(output);
                    assert!(!directory.exists());
                    assert_eq!(fs::read(&destination).ok().as_deref(), previous);

                    let output = StudioOutput::new(
                        &meta,
                        &ProjectConfiguration::default(),
                        requested.clone(),
                        extension,
                    )
                    .unwrap();
                    let staged = output.render_path().with_extension(extension);
                    fs::write(&staged, b"header").unwrap();
                    assert!(output.publish(staged.clone(), 0, 30).is_err());
                    assert!(!staged.exists());
                    assert_eq!(fs::read(&destination).ok().as_deref(), previous);
                }
            }
        }
    }

    #[test]
    fn studio_exports_publish_the_normalized_path_and_preserve_private_permissions() {
        let (root, meta) = project();
        for extension in ["mp4", "mov", "gif"] {
            for requested in [None, Some(root.path().join("folder").join("explicit.tmp"))] {
                let destination = requested
                    .clone()
                    .unwrap_or_else(|| meta.output_path())
                    .with_extension(extension);
                for bytes in [b"first".as_slice(), b"replacement".as_slice()] {
                    let output = StudioOutput::new(
                        &meta,
                        &ProjectConfiguration::default(),
                        requested.clone(),
                        extension,
                    )
                    .unwrap();
                    let directory = output.directory.path().to_owned();
                    let render = output.render_path();
                    if extension == "mp4" {
                        assert_eq!(
                            render.extension().is_some(),
                            requested.is_none() && !destination.exists()
                        );
                    }
                    let staged = render.with_extension(extension);
                    fs::write(&staged, bytes).unwrap();
                    let published = output.publish(staged, 30, 30).unwrap();
                    assert_eq!(published, destination);
                    assert_eq!(fs::read(&published).unwrap(), bytes);
                    assert!(!directory.exists());
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if bytes == b"first" {
                            fs::set_permissions(&published, fs::Permissions::from_mode(0o600))
                                .unwrap();
                        }
                        assert_eq!(
                            published.metadata().unwrap().permissions().mode() & 0o777,
                            0o600
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn studio_export_refuses_outputs_created_or_changed_while_rendering() {
        let (_root, meta) = project();
        let destination = meta.output_path();
        for bytes in [b"appeared".as_slice(), b"edited while rendering".as_slice()] {
            let output =
                StudioOutput::new(&meta, &ProjectConfiguration::default(), None, "mp4").unwrap();
            let staged = output.render_path().with_extension("mp4");
            fs::write(&staged, b"rendered").unwrap();
            fs::write(&destination, bytes).unwrap();
            assert!(output.publish(staged, 30, 30).is_err());
            assert_eq!(fs::read(&destination).unwrap(), bytes);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replacing_a_private_video_does_not_grant_inherited_read_access() {
        use std::process::Command;
        let (root, meta) = project();
        let destination = root.path().join("private.mp4");
        fs::write(&destination, b"private").unwrap();
        assert!(
            Command::new("/bin/chmod")
                .args(["+a", "everyone allow read,file_inherit,directory_inherit"])
                .arg(root.path())
                .status()
                .unwrap()
                .success()
        );
        let output = StudioOutput::new(
            &meta,
            &ProjectConfiguration::default(),
            Some(destination.clone()),
            "mp4",
        )
        .unwrap();
        let staged = output.render_path().with_extension("mp4");
        fs::write(&staged, b"rendered").unwrap();
        let check = |path: &Path| {
            let info = Command::new("/bin/ls")
                .arg("-lde")
                .arg(path)
                .output()
                .unwrap();
            assert!(info.status.success());
            assert!(!String::from_utf8_lossy(&info.stdout).contains("allow read"));
        };
        check(&staged);
        output.publish(staged, 1, 1).unwrap();
        check(&destination);
    }

    #[test]
    fn studio_export_rejects_normalized_sources_and_aliases() {
        let (root, meta) = project();
        for name in [
            "display",
            "display-source",
            "second",
            "camera",
            "voice",
            "system",
        ] {
            let source = root.path().join(name).with_extension("mp4");
            fs::write(&source, b"original").unwrap();
            let error = StudioOutput::new(
                &meta,
                &ProjectConfiguration::default(),
                Some(source.with_extension("old")),
                "mp4",
            )
            .err()
            .unwrap();
            assert!(error.contains("recording media"), "{error}");
            assert_eq!(fs::read(source).unwrap(), b"original");
        }
        let alias = root.path().join("alias.mp4");
        fs::hard_link(root.path().join("camera.mp4"), &alias).unwrap();
        assert!(
            StudioOutput::new(&meta, &ProjectConfiguration::default(), Some(alias), "mp4").is_err()
        );
        #[cfg(unix)]
        {
            let link = root.path().join("link.mp4");
            std::os::unix::fs::symlink("missing.mp4", &link).unwrap();
            assert!(
                StudioOutput::new(
                    &meta,
                    &ProjectConfiguration::default(),
                    Some(link.clone()),
                    "mp4"
                )
                .is_err()
            );
            assert!(link.is_symlink());
        }
    }
}
