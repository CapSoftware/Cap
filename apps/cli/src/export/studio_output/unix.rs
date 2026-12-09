use std::{
    fs::{self, File, Metadata},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) struct Stage {
    path: PathBuf,
    directory: File,
    file: File,
    owner: bool,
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

impl Stage {
    pub(super) fn create(parent: &Path, extension: &str) -> io::Result<Self> {
        let root = tempfile::Builder::new()
            .prefix(".cap-export-")
            .permissions(fs::Permissions::from_mode(0o700))
            .disable_cleanup(true)
            .tempdir_in(parent)?
            .keep();
        let directory = directory(&root)?;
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

    pub(super) fn file(&self) -> &File {
        &self.file
    }

    pub(super) fn encoder_path(&self) -> io::Result<PathBuf> {
        self.validate()?;
        pinned_path(&self.file)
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
        #[cfg(target_os = "macos")]
        let source = pinned_path(&self.file)?;
        #[cfg(not(target_os = "macos"))]
        let source = self.entry()?;
        self.validate()?;
        if replace {
            fs::rename(source, destination)
        } else {
            let mut path = tempfile::TempPath::from_path(source);
            path.disable_cleanup(true);
            cap_export::mp4::persist_without_replacing(path, destination).map_err(|e| e.error)
        }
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
