use super::Existing;
use std::{
    ffi::CString,
    fs::{self, File, Metadata},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

pub(super) struct Stage {
    path: PathBuf,
    directory: File,
    file: File,
    owner: bool,
    original: Option<Existing>,
}

fn changed() -> io::Error {
    io::Error::other("Export staging directory or file changed during rendering")
}

fn matches(path: &Path, metadata: &Metadata) -> bool {
    path.symlink_metadata()
        .is_ok_and(|current| current.dev() == metadata.dev() && current.ino() == metadata.ino())
}

fn directory(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn pinned_path(file: &File) -> io::Result<PathBuf> {
    let metadata = file.metadata()?;
    #[cfg(target_os = "macos")]
    let path = PathBuf::from(format!("/.vol/{}/{}", metadata.dev(), metadata.ino()));
    #[cfg(not(target_os = "macos"))]
    let path = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
    };
    let current = path.metadata()?;
    if current.dev() != metadata.dev() || current.ino() != metadata.ino() {
        return Err(changed());
    }
    Ok(path)
}

fn save_new(source: &Path, destination: &Path) -> io::Result<()> {
    let mut path = tempfile::TempPath::from_path(source);
    path.disable_cleanup(true);
    cap_export::mp4::persist_without_replacing(path, destination).map_err(|e| e.error)
}

fn exchange(source: &Path, destination: &Path) -> io::Result<()> {
    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let result =
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let result = -1;
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOTSUP | libc::ENOSYS | libc::EINVAL)
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This volume cannot safely replace an existing video. Choose a new export path.",
        ));
    }
    Err(error)
}

impl Stage {
    pub(super) fn create(parent: &Path, extension: &str) -> io::Result<Self> {
        let root = tempfile::Builder::new()
            .prefix(".cap-export-")
            .permissions(fs::Permissions::from_mode(0o700))
            .disable_cleanup(true)
            .tempdir_in(parent)?
            .keep();
        Self::adopt(root, extension)
    }

    fn adopt(root: PathBuf, extension: &str) -> io::Result<Self> {
        let directory = directory(&root)?;
        let info = directory.metadata()?;
        if info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "Cannot verify a private export folder. Choose another export location.",
            ));
        }
        let result = (|| {
            #[cfg(target_os = "macos")]
            super::set_mac_access(&directory, None)?;
            let name = format!("render.{extension}");
            let file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(pinned_path(&directory)?.join(&name))?;
            Ok(Self {
                path: root.join(name),
                directory: directory.try_clone()?,
                file,
                owner: true,
                original: None,
            })
        })();
        if result.is_err() && matches(&root, &directory.metadata()?) {
            let _ = fs::remove_dir(root);
        }
        result
    }

    pub(super) fn reopen(path: &Path, expected: &str) -> io::Result<Self> {
        let directory = directory(path.parent().ok_or_else(changed)?)?;
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let stage = Self {
            path: path.to_owned(),
            directory,
            file,
            owner: false,
            original: None,
        };
        if stage.identity()? != expected || stage.validate()? != 0 {
            return Err(changed());
        }
        Ok(stage)
    }

    pub(super) fn identity(&self) -> io::Result<String> {
        let dir = self.directory.metadata()?;
        let file = self.file.metadata()?;
        Ok(format!(
            "{}:{}:{}:{}",
            dir.dev(),
            dir.ino(),
            file.dev(),
            file.ino()
        ))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn expect_existing(&mut self, original: Existing) -> io::Result<()> {
        original.copy_permissions(&self.file)?;
        self.original = Some(original);
        Ok(())
    }

    pub(super) fn encoder_path(&self) -> io::Result<PathBuf> {
        self.validate()?;
        pinned_path(&self.file)
    }

    fn location(file: &File) -> Option<PathBuf> {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "macos")]
        let folder = {
            use std::{ffi::CStr, os::unix::ffi::OsStrExt};
            let mut name = [0; libc::PATH_MAX as usize];
            let result =
                unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, name.as_mut_ptr()) };
            (result == 0)
                .then(|| CStr::from_bytes_until_nul(&name).ok())
                .flatten()
                .map(|name| PathBuf::from(std::ffi::OsStr::from_bytes(name.to_bytes())))
        };
        #[cfg(not(target_os = "macos"))]
        let folder = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok();
        folder
    }

    fn recovery_path(&self) -> PathBuf {
        let folder = Self::location(&self.directory);
        match (folder, self.path.file_name()) {
            (Some(folder), Some(name)) => folder.join(name),
            _ => self.path.clone(),
        }
    }

    fn entry(&self) -> io::Result<PathBuf> {
        Ok(pinned_path(&self.directory)?.join(self.path.file_name().ok_or_else(changed)?))
    }

    pub(super) fn validate(&self) -> io::Result<u64> {
        let metadata = self.file.metadata()?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || !matches(
                self.path.parent().ok_or_else(changed)?,
                &self.directory.metadata()?,
            )
            || !matches(&self.entry()?, &metadata)
        {
            return Err(changed());
        }
        Ok(metadata.len())
    }

    pub(super) fn publish(self, destination: &Path, replace: bool) -> io::Result<()> {
        self.publish_with(
            destination,
            replace,
            if replace { exchange } else { save_new },
        )
    }

    fn publish_with(
        self,
        destination: &Path,
        replace: bool,
        publish: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.owner || replace != self.original.is_some() {
            return Err(changed());
        }
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(parent)?;
        let folder = pinned_path(&parent)?;
        let root = self
            .path
            .parent()
            .and_then(Path::file_name)
            .ok_or_else(changed)?;
        if !matches(&folder.join(root), &self.directory.metadata()?) {
            return Err(changed());
        }
        let target = folder.join(destination.file_name().ok_or_else(changed)?);
        let entry = self.entry()?;
        #[cfg(target_os = "macos")]
        let source = pinned_path(&self.file)?;
        #[cfg(not(target_os = "macos"))]
        let source = entry.clone();
        self.validate()?;
        let Some(original) = &self.original else {
            let render = self.file.metadata()?;
            publish(&source, &target)?;
            if !matches(destination, &render) {
                return Err(io::Error::other(format!(
                    "Export destination changed during publication. Check the render at {}.",
                    Self::location(&self.file)
                        .as_deref()
                        .unwrap_or(&target)
                        .display()
                )));
            }
            return Ok(());
        };
        if !Existing::open(&target)?.is_some_and(|current| original.unchanged(&current)) {
            return Err(io::Error::other(
                "Export destination changed during rendering",
            ));
        }

        // Rename cannot require a particular destination inode. Exchange keeps
        // the displaced entry recoverable until we know which file it was.
        let render = self.file.metadata()?;
        publish(&source, &target)?;
        let retained = || {
            io::Error::other(format!(
                "Export destination changed. Check the displaced entry at {} before retrying.",
                self.recovery_path().display()
            ))
        };
        let displaced = entry.symlink_metadata().map_err(|_| retained())?;
        let old = &original.metadata;
        let expected = old.dev() == displaced.dev()
            && old.ino() == displaced.ino()
            && old.uid() == displaced.uid()
            && old.gid() == displaced.gid()
            && old.mode() == displaced.mode()
            && old.mtime() == displaced.mtime()
            && old.mtime_nsec() == displaced.mtime_nsec()
            && old.len() == displaced.len();
        if !matches(&target, &render) {
            return Err(retained());
        }
        if !expected || !matches(destination, &render) {
            exchange(&entry, &target).map_err(|_| retained())?;
            if !matches(&entry, &render) {
                return Err(retained());
            }
            return Err(io::Error::other(
                "Export destination changed during publication",
            ));
        }
        if !matches(&entry, old) {
            return Err(retained());
        }
        if let Err(error) = fs::remove_file(&entry) {
            eprintln!(
                "Export saved. Could not remove the original at {}: {error}",
                self.recovery_path().display()
            );
        }
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.owner {
            return;
        }
        if let (Ok(entry), Ok(file)) = (self.entry(), self.file.metadata())
            && matches(&entry, &file)
        {
            let _ = fs::remove_file(entry);
        }
        if let Some(root) = self.path.parent()
            && let Ok(dir) = self.directory.metadata()
            && matches(root, &dir)
        {
            let _ = fs::remove_dir(root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn replacement(root: &Path) -> (Stage, PathBuf) {
        let path = root.join("out.mp4");
        fs::write(&path, b"original").unwrap();
        let original = Existing::open(&path).unwrap().unwrap();
        let mut stage = Stage::create(root, "mp4").unwrap();
        fs::write(stage.path(), b"render").unwrap();
        stage.expect_existing(original).unwrap();
        (stage, path)
    }

    #[test]
    fn preserves_a_late_arrival_after_copying_permissions() {
        for kind in ["file", "directory", "symlink"] {
            let dir = tempfile::tempdir().unwrap();
            let (stage, path) = replacement(dir.path());
            let old = dir.path().join("old");
            let foreign = dir.path().join("foreign");
            let result = stage.publish_with(&path, true, |source, target| {
                fs::rename(&path, &old)?;
                match kind {
                    "directory" => {
                        fs::create_dir(&path)?;
                        fs::write(path.join("keep"), b"unrelated")?;
                    }
                    "symlink" => {
                        fs::write(&foreign, b"unrelated")?;
                        symlink(&foreign, &path)?;
                    }
                    _ => fs::write(&path, b"unrelated")?,
                }
                exchange(source, target)
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&old).unwrap(), b"original");
            assert_eq!(path.is_symlink(), kind == "symlink");
            let keep = if kind == "directory" {
                path.join("keep")
            } else {
                path
            };
            assert_eq!(fs::read(keep).unwrap(), b"unrelated");
            assert_eq!(
                fs::read_dir(dir.path()).unwrap().count(),
                if kind == "symlink" { 3 } else { 2 }
            );
        }
    }

    #[test]
    fn second_arrival_keeps_both_files_and_reports_the_displaced_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (stage, path) = replacement(dir.path());
        let recovery = stage.recovery_path();
        let saved = dir.path().join("old");
        let moved = dir.path().join("moved");
        let result = stage.publish_with(&path, true, |source, target| {
            fs::rename(&path, &saved)?;
            fs::write(&path, b"first")?;
            exchange(source, target)?;
            fs::rename(&path, &moved)?;
            fs::write(&path, b"second")
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains(&recovery.canonicalize().unwrap().display().to_string())
        );
        assert_eq!(fs::read(saved).unwrap(), b"original");
        assert_eq!(fs::read(moved).unwrap(), b"render");
        assert_eq!(fs::read(path).unwrap(), b"second");
        assert_eq!(fs::read(recovery).unwrap(), b"first");
    }

    #[test]
    fn redirecting_a_parent_link_cannot_move_the_export_or_its_backup() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let link = dir.path().join("link");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        symlink(&a, &link).unwrap();
        let (stage, path) = replacement(&link);
        let result = stage.publish_with(&path, true, |source, target| {
            fs::remove_file(&link)?;
            symlink(&b, &link)?;
            exchange(source, target)
        });
        assert!(result.is_err());
        assert_eq!(fs::read(a.join("out.mp4")).unwrap(), b"original");
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&b).unwrap().count(), 0);
    }

    #[test]
    fn a_new_export_cannot_report_success_at_a_redirected_path() {
        let dir = tempfile::tempdir().unwrap();
        let foreign = dir.path().join("foreign");
        let link = dir.path().join("link");
        fs::create_dir(&foreign).unwrap();
        symlink(dir.path(), &link).unwrap();
        let stage = Stage::create(&link, "mp4").unwrap();
        fs::write(stage.path(), b"render").unwrap();
        let error = stage
            .publish_with(&link.join("out.mp4"), false, |source, target| {
                fs::remove_file(&link)?;
                symlink(&foreign, &link)?;
                save_new(source, target)
            })
            .unwrap_err();
        let saved = dir.path().join("out.mp4").canonicalize().unwrap();
        assert!(error.to_string().contains(&saved.display().to_string()));
        assert_eq!(fs::read(saved).unwrap(), b"render");
        assert_eq!(fs::read_dir(foreign).unwrap().count(), 0);
    }

    #[test]
    fn a_permissive_substitute_directory_is_never_adopted() {
        let dir = tempfile::tempdir().unwrap();
        for populated in [false, true] {
            let foreign = dir.path().join(populated.to_string());
            fs::create_dir(&foreign).unwrap();
            fs::set_permissions(&foreign, fs::Permissions::from_mode(0o755)).unwrap();
            if populated {
                fs::write(foreign.join("keep"), b"unrelated").unwrap();
            }
            assert!(Stage::adopt(foreign.clone(), "mp4").is_err());
            assert_eq!(
                fs::read_dir(foreign).unwrap().count(),
                usize::from(populated)
            );
        }
    }
}
