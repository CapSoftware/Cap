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

pub(super) fn check_metadata(original: &File, replacement: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let refuse = || {
        io::Error::other("Cannot preserve this video's file metadata. Choose a new export path.")
    };
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        if original.metadata()?.st_flags() != replacement.metadata()?.st_flags() {
            return Err(refuse());
        }
    }
    // A volume can label every new file. Only accept the same label assigned
    // independently to the render. Never transplant security or content metadata.
    let label = |file: &File| -> io::Result<Option<Vec<u8>>> {
        let fd = file.as_raw_fd();
        let mut names = [0u8; 256];
        #[cfg(target_os = "macos")]
        let name = c"com.apple.provenance";
        #[cfg(target_os = "linux")]
        let name = c"security.selinux";
        #[cfg(target_os = "macos")]
        let size = unsafe { libc::flistxattr(fd, names.as_mut_ptr().cast(), names.len(), 0) };
        #[cfg(target_os = "linux")]
        let size = unsafe { libc::flistxattr(fd, names.as_mut_ptr().cast(), names.len()) };
        if size == 0
            || (size < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ENOTSUP))
        {
            return Ok(None);
        }
        if size != name.to_bytes_with_nul().len() as isize
            || &names[..size as usize] != name.to_bytes_with_nul()
        {
            return Err(refuse());
        }
        let mut value = vec![0u8; 4096];
        #[cfg(target_os = "linux")]
        let size =
            unsafe { libc::fgetxattr(fd, name.as_ptr(), value.as_mut_ptr().cast(), value.len()) };
        #[cfg(target_os = "macos")]
        let size = unsafe {
            libc::fgetxattr(
                fd,
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if size < 0 {
            return Err(refuse());
        }
        value.truncate(size as usize);
        Ok(Some(value))
    };
    if label(original)? != label(replacement)? {
        return Err(refuse());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn inherit_file_access(folder: &Path, render: &File) -> io::Result<File> {
    // A private staging folder cannot pass on file-only rules from the
    // destination. Let macOS calculate them on an empty sibling instead.
    let reference = File::options()
        .write(true)
        .create_new(true)
        .open(folder.join(format!(".cap-permissions-{}", uuid::Uuid::new_v4())))?;
    fs::remove_file(pinned_path(&reference)?)?;
    super::mac_acl::apply(render, Some(&reference))?;
    if !same_access(&reference.metadata()?, &render.metadata()?)
        || !super::mac_acl::matches(&reference, render)?
    {
        return Err(io::Error::other(
            "Cannot preserve the destination folder's file permissions",
        ));
    }
    Ok(reference)
}

fn same_access(before: &Metadata, after: &Metadata) -> bool {
    before.uid() == after.uid() && before.gid() == after.gid() && before.mode() == after.mode()
}

fn unchanged_file(before: &Metadata, after: &Metadata) -> bool {
    before.dev() == after.dev()
        && before.ino() == after.ino()
        && same_access(before, after)
        && before.nlink() == after.nlink()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.len() == after.len()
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
            super::mac_acl::apply(&directory, None)?;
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
            #[cfg(target_os = "macos")]
            let reference = inherit_file_access(&folder, &self.file)?;
            let render = self.file.metadata()?;
            publish(&source, &target)?;
            let verified = matches(destination, &render)
                && self
                    .file
                    .metadata()
                    .is_ok_and(|current| unchanged_file(&render, &current));
            #[cfg(target_os = "macos")]
            let verified =
                verified && super::mac_acl::matches(&reference, &self.file).unwrap_or(false);
            if !verified {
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
        let old = &original.metadata;
        if !same_access(old, &render) || render.nlink() != 1 {
            return Err(changed());
        }
        original.verify_access(&self.file)?;
        publish(&source, &target)?;
        let retained = || {
            io::Error::other(format!(
                "Export destination changed. Check the displaced entry at {} before retrying.",
                self.recovery_path().display()
            ))
        };
        let displaced = entry.symlink_metadata().map_err(|_| retained())?;
        let expected = unchanged_file(old, &displaced)
            && self
                .file
                .metadata()
                .is_ok_and(|current| unchanged_file(&render, &current))
            && original.verify_access(&self.file).is_ok();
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

    #[cfg(target_os = "macos")]
    #[test]
    fn a_new_export_inherits_file_only_restrictions_from_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path();
        let status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone deny read,file_inherit,only_inherit"])
            .arg(parent)
            .status()
            .unwrap();
        assert!(status.success());
        let normal = parent.join("normal.mp4");
        fs::write(&normal, b"control").unwrap();
        assert!(fs::read(&normal).is_err());
        let stage = Stage::create(parent, "mp4").unwrap();
        fs::write(stage.path(), b"render").unwrap();
        let output = parent.join("new.mp4");
        stage.publish(&output, false).unwrap();
        assert!(fs::read(&output).is_err());
        assert_eq!(fs::metadata(output).unwrap().len(), 6);
        assert_eq!(fs::read_dir(parent).unwrap().count(), 2);
    }

    #[test]
    fn a_late_change_to_render_permissions_restores_the_private_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.mp4");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let before = path.metadata().unwrap();
        let (stage, path) = replacement(dir.path());
        let entry = stage.path().to_owned();
        let result = stage.publish_with(&path, true, |source, target| {
            assert_eq!(entry.metadata()?.mode() & 0o777, 0o600);
            fs::set_permissions(&entry, fs::Permissions::from_mode(0o644))?;
            exchange(source, target)
        });
        assert!(result.is_err());
        assert!(matches(&path, &before));
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn a_changed_render_is_rejected_before_exchanging_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let (stage, path) = replacement(dir.path());
        let before = path.metadata().unwrap();
        let mode = before.mode() ^ 0o004;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(mode)).unwrap();
        let result = stage.publish_with(&path, true, |_, _| {
            panic!("A render with different permissions reached the exchange")
        });
        assert!(result.is_err());
        assert!(matches(&path, &before));
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn new_export_detects_a_mode_change_during_publication() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("new.mp4");
        let stage = Stage::create(dir.path(), "mp4").unwrap();
        fs::write(stage.path(), b"render").unwrap();
        let error = stage
            .publish_with(&output, false, |source, target| {
                save_new(source, target)?;
                let mode = output.metadata()?.mode() ^ 0o004;
                fs::set_permissions(&output, fs::Permissions::from_mode(mode))
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&output.canonicalize().unwrap().display().to_string())
        );
        assert_eq!(fs::read(&output).unwrap(), b"render");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn new_export_detects_an_acl_only_change_after_rename() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("new.mp4");
        let stage = Stage::create(dir.path(), "mp4").unwrap();
        fs::write(stage.path(), b"render").unwrap();
        let mode = stage.path().metadata().unwrap().mode();
        let error = stage
            .publish_with(&output, false, |source, target| {
                save_new(source, target)?;
                let status = std::process::Command::new("/bin/chmod")
                    .args(["+a", "everyone deny read"])
                    .arg(&output)
                    .status()?;
                assert!(status.success());
                assert_eq!(output.metadata()?.mode(), mode);
                Ok(())
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&output.canonicalize().unwrap().display().to_string())
        );
        assert_eq!(
            fs::read(&output).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(output.metadata().unwrap().len(), 6);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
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

    #[cfg(target_os = "macos")]
    #[test]
    fn a_late_acl_change_is_preserved_on_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let (stage, path) = replacement(dir.path());
        let before = path.metadata().unwrap();
        let result = stage.publish_with(&path, true, |source, target| {
            let status = std::process::Command::new("/bin/chmod")
                .args(["+a", "everyone deny read"])
                .arg(&path)
                .status()?;
            assert!(status.success());
            let after = path.metadata()?;
            assert_eq!(before.ino(), after.ino());
            assert_eq!(before.mode(), after.mode());
            assert_eq!(before.len(), after.len());
            assert_eq!(before.modified()?, after.modified()?);
            assert!(fs::read(&path).is_err());
            exchange(source, target)
        });
        assert!(result.is_err());
        assert!(fs::read(&path).is_err());
        assert_eq!(path.metadata().unwrap().ino(), before.ino());
        let access = std::process::Command::new("/bin/ls")
            .arg("-le")
            .arg(&path)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&access.stdout).contains("everyone deny read"));
    }

    #[test]
    fn refuses_to_discard_extended_attributes_on_replacement() {
        use std::os::fd::AsRawFd;
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out.mp4");
        fs::write(&output, b"original").unwrap();
        let original = File::options()
            .read(true)
            .write(true)
            .open(&output)
            .unwrap();
        let value = b"preserve";
        #[cfg(target_os = "linux")]
        let names = [c"user.cap-test"];
        #[cfg(target_os = "macos")]
        let names = [
            c"user.cap-test",
            c"com.apple.metadata:_kMDItemUserTags",
            c"com.apple.metadata:kMDItemFinderComment",
            c"com.apple.ResourceFork",
        ];
        for name in names {
            let fd = original.as_raw_fd();
            #[cfg(target_os = "linux")]
            let result = unsafe {
                libc::fsetxattr(fd, name.as_ptr(), value.as_ptr().cast(), value.len(), 0)
            };
            #[cfg(target_os = "macos")]
            let result = unsafe {
                libc::fsetxattr(fd, name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0)
            };
            assert_eq!(result, 0, "{}", io::Error::last_os_error());
            let existing = Existing::open(&output).unwrap().unwrap();
            let mut stage = Stage::create(dir.path(), "mp4").unwrap();
            fs::write(stage.path(), b"render").unwrap();
            let error = stage.expect_existing(existing).unwrap_err();
            assert!(error.to_string().contains("new export path"), "{error}");
            assert_eq!(fs::read(&output).unwrap(), b"original");
            assert!(matches(&output, &original.metadata().unwrap()));
            #[cfg(target_os = "linux")]
            let result = unsafe { libc::fremovexattr(fd, name.as_ptr()) };
            #[cfg(target_os = "macos")]
            let result = unsafe { libc::fremovexattr(fd, name.as_ptr(), 0) };
            assert_eq!(result, 0, "{}", io::Error::last_os_error());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_to_make_hidden_exports_visible() {
        use std::os::{fd::AsRawFd, macos::fs::MetadataExt};
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("private.mp4");
        fs::write(&output, b"original").unwrap();
        let file = File::open(&output).unwrap();
        assert_eq!(
            unsafe { libc::fchflags(file.as_raw_fd(), libc::UF_HIDDEN) },
            0
        );
        let mut stage = Stage::create(dir.path(), "mp4").unwrap();
        let error = stage
            .expect_existing(Existing::open(&output).unwrap().unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("new export path"));
        assert_ne!(output.metadata().unwrap().st_flags() & libc::UF_HIDDEN, 0);
        assert_eq!(fs::read(&output).unwrap(), b"original");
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
