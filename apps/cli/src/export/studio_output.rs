use std::{
    fs::{self, File, Metadata},
    io,
    path::{Path, PathBuf},
};

use cap_project::{BackgroundSource, ProjectConfiguration, RecordingMeta, StudioRecordingMeta};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix::Stage;
#[cfg(windows)]
use windows::Stage;

const WORKER_FILE: &str = "CAP_STUDIO_EXPORT_FILE_ID";

pub(crate) struct ExportStage(Stage);

impl ExportStage {
    pub(crate) fn reserve(parent: &Path, extension: &str) -> io::Result<Self> {
        Stage::create(parent, extension).map(Self)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }

    pub(crate) fn configure(&self, command: &mut tokio::process::Command) -> io::Result<()> {
        command
            .arg(self.0.path())
            .env(WORKER_FILE, self.0.identity()?);
        Ok(())
    }

    pub(crate) fn publish(self, output: &Path) -> io::Result<u64> {
        let bytes = self.0.validate()?;
        if bytes == 0 {
            return Err(io::Error::other("Export produced an empty file"));
        }
        self.0.publish(output, false)?;
        Ok(bytes)
    }

    fn worker(path: &Path) -> io::Result<Option<Stage>> {
        std::env::var_os(WORKER_FILE)
            .map(|expected| {
                Stage::reopen(
                    path,
                    expected
                        .to_str()
                        .ok_or_else(|| io::Error::other("Invalid export file ID"))?,
                )
            })
            .transpose()
    }

    pub(super) fn copy_from_worker(source: &Path, output: &Path) -> io::Result<bool> {
        let Some(stage) = Self::worker(output)? else {
            return Ok(false);
        };
        let mut from = File::open(source)?;
        let mut to = File::options().write(true).open(stage.encoder_path()?)?;
        let bytes = io::copy(&mut from, &mut to)?;
        if stage.validate()? != bytes || bytes == 0 {
            return Err(io::Error::other("Incomplete Instant export"));
        }
        Ok(true)
    }
}

pub(super) struct StudioOutput {
    destination: PathBuf,
    stage: Stage,
    existing: Option<Existing>,
    allow_streaming: bool,
    worker: bool,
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
        let suffix = destination
            .extension()
            .filter(|ext| ext.eq_ignore_ascii_case(extension))
            .unwrap_or(extension.as_ref())
            .to_owned();
        if !destination.set_extension(suffix) {
            return Err("A Studio export needs an output file name".into());
        }
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let error = |e| format!("Cannot prepare export to {}: {e}", destination.display());
        if let Some(stage) = ExportStage::worker(&destination).map_err(error)? {
            return Ok(Self {
                destination,
                stage,
                existing: None,
                allow_streaming: mp4_path,
                worker: true,
            });
        }
        fs::create_dir_all(parent).map_err(error)?;
        let existing = Existing::open(&destination).map_err(error)?;
        if existing.is_some() {
            protect_sources(meta, config, &destination)?;
        }
        let stage = Stage::create(parent, extension).map_err(error)?;
        Ok(Self {
            allow_streaming: mp4_path && existing.is_none(),
            destination,
            stage,
            existing,
            worker: false,
        })
    }

    pub(super) fn builder(&self, project: PathBuf) -> Result<cap_export::ExporterBuilder, String> {
        let encoder_path = self
            .stage
            .encoder_path()
            .map_err(|e| format!("Cannot open reserved export file: {e}"))?;
        let builder = cap_export::ExporterBase::builder(project).with_reserved_output(
            self.stage.path().to_owned(),
            encoder_path,
            self.allow_streaming,
        );
        #[cfg(windows)]
        let builder = builder.with_reserved_output_guard(self.stage.encoder_guard());
        Ok(builder)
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
        if rendered_path != self.stage.path()
            || self.stage.validate().map_err(|e| e.to_string())? == 0
        {
            return Err("Export did not produce a non-empty video file".into());
        }
        if self.worker {
            return Ok(self.destination);
        }
        let destination = self.destination;
        let error = |e| format!("Could not publish export to {}: {e}", destination.display());
        let mut stage = self.stage;
        let replace = self.existing.is_some();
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
            stage.expect_existing(existing).map_err(error)?;
            #[cfg(windows)]
            stage
                .expect_existing(existing.identity.as_file(), &existing.metadata)
                .map_err(error)?;
        }
        stage.publish(&destination, replace).map_err(error)?;
        Ok(destination)
    }
}

#[cfg(target_os = "macos")]
mod mac_acl {
    use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd};

    unsafe extern "C" {
        fn acl_init(count: libc::c_int) -> *mut c_void;
        fn acl_get_fd(fd: libc::c_int) -> *mut c_void;
        fn acl_set_fd(fd: libc::c_int, acl: *mut c_void) -> libc::c_int;
        fn acl_size(acl: *mut c_void) -> isize;
        fn acl_copy_ext(out: *mut c_void, acl: *mut c_void, size: isize) -> isize;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }

    struct Acl(*mut c_void);

    impl Drop for Acl {
        fn drop(&mut self) {
            unsafe { acl_free(self.0) };
        }
    }

    impl Acl {
        fn read(file: Option<&File>) -> io::Result<(Self, bool)> {
            if let Some(file) = file {
                let acl = unsafe { acl_get_fd(file.as_raw_fd()) };
                if !acl.is_null() {
                    return Ok((Self(acl), false));
                }
                let error = io::Error::last_os_error();
                if !matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP)) {
                    return Err(error);
                }
            }
            let acl = unsafe { acl_init(0) };
            if acl.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok((Self(acl), true))
        }

        fn bytes(&self) -> io::Result<Vec<u8>> {
            let size = unsafe { acl_size(self.0) };
            if size < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut data = vec![0u8; size as usize];
            let written = unsafe { acl_copy_ext(data.as_mut_ptr().cast(), self.0, size) };
            if written < 0 {
                return Err(io::Error::last_os_error());
            }
            data.truncate(written as usize);
            Ok(data)
        }
    }

    pub(super) fn matches(first: &File, second: &File) -> io::Result<bool> {
        Ok(Acl::read(Some(first))?.0.bytes()? == Acl::read(Some(second))?.0.bytes()?)
    }

    pub(super) fn apply(file: &File, original: Option<&File>) -> io::Result<()> {
        // COPYFILE_ACL merges inherited grants. Set the exact original ACL instead.
        let (acl, empty) = Acl::read(original)?;
        if unsafe { acl_set_fd(file.as_raw_fd(), acl.0) } != 0 {
            let error = io::Error::last_os_error();
            if !empty || error.raw_os_error() != Some(libc::ENOTSUP) {
                return Err(error);
            }
        }
        Ok(())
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
    if let Some(path) = &config.camera_picture {
        check(&meta.project_path.join(path))?;
    }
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
                && self.metadata.uid() == other.metadata.uid()
                && self.metadata.gid() == other.metadata.gid()
                && self.metadata.ctime() == other.metadata.ctime()
                && self.metadata.ctime_nsec() == other.metadata.ctime_nsec()
        };
        #[cfg(windows)]
        let same = self.identity == other.identity;
        same && self.metadata.len() == other.metadata.len()
            && self.metadata.modified().ok() == other.metadata.modified().ok()
            && self.metadata.permissions() == other.metadata.permissions()
    }

    #[cfg(unix)]
    fn copy_permissions(&self, replacement: &File) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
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
        mac_acl::apply(replacement, Some(&self.file))?;
        self.verify_access(replacement)
    }

    #[cfg(unix)]
    fn verify_access(&self, replacement: &File) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        if !mac_acl::matches(&self.file, replacement)? {
            return Err(io::Error::other("Export file access permissions changed"));
        }
        #[cfg(target_os = "linux")]
        for file in [&self.file, replacement] {
            use std::os::fd::AsRawFd;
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
        unix::check_metadata(&self.file, replacement)
    }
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
    fn matching_extensions_keep_their_case() {
        let (root, meta) = project();
        let config = ProjectConfiguration::default();
        let existing = root.path().join("demo.gif");
        fs::write(&existing, b"original").unwrap();
        for (name, format, expected) in [
            ("demo.mp4/", "mp4", "demo.mp4"),
            ("demo.GIF/", "gif", "demo.GIF"),
            ("demo.GIF", "gif", "demo.GIF"),
            ("demo.MP4", "mp4", "demo.MP4"),
            ("demo.mp4", "mp4", "demo.mp4"),
            ("demo", "mp4", "demo.mp4"),
            ("demo.webm", "mp4", "demo.mp4"),
        ] {
            let output =
                StudioOutput::new(&meta, &config, Some(root.path().join(name)), format).unwrap();
            assert_eq!(
                output.destination.as_os_str(),
                root.path().join(expected).as_os_str()
            );
        }
        assert_eq!(fs::read(existing).unwrap(), b"original");
    }

    #[test]
    fn worker_must_render_into_the_reserved_empty_file() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("approved.mov");
        let stage = ExportStage::reserve(root.path(), "mov").unwrap();
        let path = stage.0.path();
        let id = stage.0.identity().unwrap();
        assert!(Stage::reopen(path, "different-file").is_err());
        let worker = Stage::reopen(path, &id).unwrap();
        fs::write(worker.encoder_path().unwrap(), b"from worker").unwrap();
        drop(worker);
        assert!(Stage::reopen(path, &id).is_err());
        assert_eq!(stage.publish(&output).unwrap(), 11);
        assert_eq!(fs::read(output).unwrap(), b"from worker");
    }

    #[test]
    fn worker_failure_leaves_unowned_files_alone() {
        let root = tempfile::tempdir().unwrap();
        let stage = ExportStage::reserve(root.path(), "gif").unwrap();
        let rendered = stage.0.path().to_owned();
        let keep = rendered.with_file_name("keep");
        fs::write(&keep, b"unrelated").unwrap();
        drop(stage);
        assert!(!rendered.exists());
        assert_eq!(fs::read(keep).unwrap(), b"unrelated");
    }

    #[cfg(unix)]
    #[test]
    fn swapped_files_and_directories_cannot_redirect_the_encoder_or_cleanup() {
        use std::os::unix::fs::symlink;
        for directory in [true, false] {
            for link in [true, false] {
                for publish in [true, false] {
                    let root = tempfile::tempdir().unwrap();
                    let stage = ExportStage::reserve(root.path(), "mp4").unwrap();
                    let path = stage.0.path().to_owned();
                    let encoder = stage.0.encoder_path().unwrap();
                    let target = if directory {
                        path.parent().unwrap()
                    } else {
                        &path
                    };
                    let moved = root.path().join("moved");
                    fs::rename(target, &moved).unwrap();
                    let foreign = root.path().join("foreign");
                    let replacement = if link { &foreign } else { target };
                    let fake = if directory {
                        fs::create_dir(replacement).unwrap();
                        replacement.join("render.mp4")
                    } else {
                        replacement.to_owned()
                    };
                    fs::write(&fake, b"unrelated").unwrap();
                    let keep = fake.with_file_name("keep");
                    fs::write(&keep, b"stay").unwrap();
                    if link {
                        symlink(replacement, target).unwrap();
                    }
                    fs::write(encoder, b"real render").unwrap();
                    assert!(stage.0.validate().is_err());
                    let output = root.path().join("final.mp4");
                    if publish {
                        assert!(stage.publish(&output).is_err());
                    } else {
                        drop(stage);
                    }
                    assert!(!output.exists());
                    assert_eq!(fs::read(&fake).unwrap(), b"unrelated");
                    assert_eq!(fs::read(&keep).unwrap(), b"stay");
                }
            }
        }
    }

    #[test]
    fn camera_picture_cannot_be_an_export_destination() {
        let (root, meta) = project();
        let config = ProjectConfiguration {
            camera_picture: Some("camera.gif".into()),
            ..Default::default()
        };
        let asset = root.path().join("camera.gif");
        fs::write(&asset, b"private").unwrap();
        assert!(StudioOutput::new(&meta, &config, Some(asset.clone()), "gif").is_err());
        assert_eq!(fs::read(asset).unwrap(), b"private");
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
                    let directory = output.stage.path().parent().unwrap().to_owned();
                    let staged = output.stage.path().to_owned().with_extension(extension);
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
                    let staged = output.stage.path().to_owned().with_extension(extension);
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
                    let directory = output.stage.path().parent().unwrap().to_owned();
                    let render = output.stage.path().to_owned();
                    if extension == "mp4" {
                        assert_eq!(
                            output.allow_streaming,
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
            let staged = output.stage.path().to_owned().with_extension("mp4");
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
        let staged = output.stage.path().to_owned().with_extension("mp4");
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
