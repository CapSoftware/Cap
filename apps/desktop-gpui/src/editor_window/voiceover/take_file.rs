use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use same_file::Handle;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Directory {
    path: PathBuf,
    handle: Handle,
}

impl Directory {
    pub(super) fn project(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let path = path.parent().ok_or(io::ErrorKind::InvalidInput)?.join(name);
        let handle = Handle::from_file(platform::project(&path)?)?;
        Ok(Self { path, handle })
    }

    fn child(&self, name: &str, create: bool) -> io::Result<Self> {
        let handle = Handle::from_file(platform::child(self, name, create)?)?;
        Ok(Self {
            path: self.path.join(name),
            handle,
        })
    }
}

#[derive(Debug)]
pub(super) struct TakeFile {
    project: Directory,
    assets: Directory,
    pub(super) audio: Directory,
    path: PathBuf,
    file: Handle,
    cleanup: bool,
}

impl TakeFile {
    pub(super) fn create(project: Directory) -> io::Result<Self> {
        let assets = project.child("assets", true)?;
        let audio = assets.child("audio", true)?;
        let mut bytes = [0; 16];
        getrandom::getrandom(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        let name = format!("voiceover-{:032x}.wav", u128::from_ne_bytes(bytes));
        let path = audio.path.join(&name);
        let file = Handle::from_file(platform::create(&audio, &name)?)?;
        let take = Self {
            project,
            assets,
            audio,
            path,
            file,
            cleanup: true,
        };
        take.validate()?;
        Ok(take)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn as_file(&self) -> &File {
        self.file.as_file()
    }

    pub(super) fn retain(&mut self) {
        self.cleanup = false;
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        let project = Directory::project(&self.project.path)?;
        if project != self.project
            || project.child("assets", false)? != self.assets
            || self.assets.child("audio", false)? != self.audio
            || !platform::matches_file(self)?
        {
            return Err(io::Error::other("Voiceover location changed"));
        }
        Ok(())
    }

    pub(super) fn belongs_to(&self, project: &Path) -> bool {
        self.project.path == project && self.validate().is_ok()
    }
}

impl Drop for TakeFile {
    fn drop(&mut self) {
        if self.cleanup
            && let Err(error) = platform::discard(self)
        {
            tracing::warn!(%error, "Could not discard voiceover");
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        },
    };

    const DIRECTORY: libc::c_int = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    impl Directory {
        pub(super) fn fd(&self) -> libc::c_int {
            self.handle.as_file().as_raw_fd()
        }

        pub(in super::super) fn free_bytes(&self) -> io::Result<u64> {
            let mut stat = std::mem::MaybeUninit::uninit();
            if unsafe { libc::fstatvfs(self.fd(), stat.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let stat = unsafe { stat.assume_init() };
            let size = if stat.f_frsize == 0 {
                stat.f_bsize
            } else {
                stat.f_frsize
            };
            #[cfg(target_os = "macos")]
            let available = u64::from(stat.f_bavail);
            #[cfg(not(target_os = "macos"))]
            let available = stat.f_bavail;
            Ok(available.saturating_mul(size))
        }
    }

    pub(super) fn project(path: &Path) -> io::Result<File> {
        File::options()
            .read(true)
            .custom_flags(DIRECTORY)
            .open(path)
    }

    fn open(parent: &Directory, name: &std::ffi::CStr, flags: libc::c_int) -> io::Result<File> {
        let fd = unsafe { libc::openat(parent.fd(), name.as_ptr(), flags, 0o600 as libc::c_uint) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn child(parent: &Directory, name: &str, create: bool) -> io::Result<File> {
        let name = CString::new(name)?;
        if create && unsafe { libc::mkdirat(parent.fd(), name.as_ptr(), 0o700) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        open(parent, &name, DIRECTORY)
    }

    pub(super) fn create(audio: &Directory, name: &str) -> io::Result<File> {
        open(
            audio,
            &CString::new(name)?,
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    }

    fn filename(take: &TakeFile) -> io::Result<CString> {
        Ok(CString::new(
            take.path
                .file_name()
                .ok_or(io::ErrorKind::InvalidInput)?
                .as_bytes(),
        )?)
    }

    pub(super) fn matches_file(take: &TakeFile) -> io::Result<bool> {
        let name = filename(take)?;
        let mut stat = std::mem::MaybeUninit::uninit();
        if unsafe {
            libc::fstatat(
                take.audio.fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let stat = unsafe { stat.assume_init() };
        #[cfg(target_os = "macos")]
        let device = stat.st_dev as u64;
        #[cfg(not(target_os = "macos"))]
        let device = stat.st_dev;
        Ok(stat.st_mode & libc::S_IFMT == libc::S_IFREG
            && stat.st_nlink == 1
            && device == take.file.dev()
            && stat.st_ino == take.file.ino())
    }

    pub(super) fn discard(take: &TakeFile) -> io::Result<()> {
        let name = filename(take)?;
        if matches_file(take)? && unsafe { libc::unlinkat(take.audio.fd(), name.as_ptr(), 0) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE},
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FileDispositionInfo, GetFileInformationByHandle,
            SetFileInformationByHandle,
        },
    };

    impl Directory {
        pub(in super::super) fn free_bytes(&self) -> io::Result<u64> {
            cap_utils::disk_space::free_bytes_for_path(&self.path)
        }
    }

    pub(super) fn project(path: &Path) -> io::Result<File> {
        let file = File::options()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let info = file.metadata()?;
        if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("Expected a local voiceover directory"));
        }
        Ok(file)
    }

    pub(super) fn child(parent: &Directory, name: &str, create: bool) -> io::Result<File> {
        let path = parent.path.join(name);
        if create
            && let Err(error) = std::fs::create_dir(&path)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        project(&path)
    }

    pub(super) fn create(audio: &Directory, name: &str) -> io::Result<File> {
        File::options()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(audio.path.join(name))
    }

    pub(super) fn matches_file(take: &TakeFile) -> io::Result<bool> {
        let file = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&take.path)?;
        let mut info = std::mem::MaybeUninit::uninit();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let info = unsafe { info.assume_init() };
        Ok(info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && info.nNumberOfLinks == 1
            && Handle::from_file(file)? == take.file)
    }

    pub(super) fn discard(take: &TakeFile) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        if unsafe {
            SetFileInformationByHandle(
                take.as_file().as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
