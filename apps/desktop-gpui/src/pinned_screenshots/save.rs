use std::{fs, io, path::Path};

pub(super) fn save_pinned_image(source: &Path, destination: &Path) -> io::Result<()> {
    save_pinned_image_with(source, destination, |parent, existing| {
        stage_pinned_image(source, parent, existing)
    })
}

struct StagedPin {
    path: tempfile::TempPath,
    _directory: Option<tempfile::TempDir>,
}

fn save_pinned_image_with(
    source: &Path,
    destination: &Path,
    stage: impl FnOnce(&Path, Option<&fs::File>) -> io::Result<StagedPin>,
) -> io::Result<()> {
    if !source.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let target = match fs::symlink_metadata(destination) {
        Ok(meta) if meta.is_symlink() => fs::canonicalize(destination)?,
        Ok(_) => destination.to_path_buf(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = destination.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let staged = stage(parent, None)?;
            cap_export::mp4::persist_without_replacing(staged.path, destination)?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if !target.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if crate::automation::is_same_file(source, &target)? {
        return Ok(());
    }
    let mut options = fs::File::options();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let original = options.open(&target)?;
    let before = original.metadata()?;
    if !before.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let staged = stage(parent, Some(&original))?;
    #[cfg(windows)]
    preserve_pin_access(&target, &staged.path)?;
    let after = fs::symlink_metadata(&target)?;
    #[cfg(unix)]
    let unchanged = {
        use std::os::unix::fs::MetadataExt as _;
        before.dev() == after.dev()
            && before.ino() == after.ino()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec()
    };
    #[cfg(windows)]
    let unchanged =
        same_file::Handle::from_file(original)? == same_file::Handle::from_path(&target)?;
    if !unchanged
        || !after.is_file()
        || before.permissions() != after.permissions()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
    {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    staged.path.persist(target)?;
    Ok(())
}

#[cfg(unix)]
fn stage_pinned_image(
    source: &Path,
    parent: &Path,
    existing: Option<&fs::File>,
) -> io::Result<StagedPin> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _, fchown};

    let mut input = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(source)?;
    let meta = input.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut directory = None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let access = {
        let inherited = acl::read(staged.as_file())?;
        let saved = existing.map(acl::read).transpose()?;
        if inherited.is_some() || matches!(saved, Some(Some(_))) {
            // A directory ACL can grant access even to a 0600 file on macOS.
            // Keep the copy inaccessible until the destination ACL and mode agree.
            let private = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(parent)?;
            let mode = private.path().metadata()?.mode();
            if mode & 0o700 != 0o700 {
                fs::set_permissions(
                    private.path(),
                    fs::Permissions::from_mode(0o700 | (mode & 0o2000)),
                )?;
            }
            #[cfg(target_os = "macos")]
            acl::apply(&fs::File::open(private.path())?, None)?;
            staged = tempfile::NamedTempFile::new_in(private.path())?;
            directory = Some(private);
        }
        saved.unwrap_or(inherited)
    };
    copy_pin_bytes(&mut input, staged.as_file_mut())?;
    if staged.as_file().metadata()?.len() != meta.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let allowed = match existing {
        Some(target) => target.metadata()?,
        None => {
            // An empty sibling observes the directory defaults and umask without
            // changing the process mask or exposing an incomplete image.
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(parent)?
                .as_file()
                .metadata()?
        }
    };
    let current = staged.as_file().metadata()?;
    if current.uid() != allowed.uid() || current.gid() != allowed.gid() {
        fchown(staged.as_file(), Some(allowed.uid()), Some(allowed.gid()))?;
    }
    #[cfg(target_os = "macos")]
    if directory.is_some() {
        acl::apply(staged.as_file(), access.as_ref())?;
    }
    #[cfg(target_os = "linux")]
    if directory.is_some() {
        acl::apply(staged.as_file(), access.as_deref())?;
    }
    let mode = meta.mode() & allowed.mode() & 0o777;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    staged.as_file().sync_all()?;
    Ok(StagedPin {
        path: staged.into_temp_path(),
        _directory: directory,
    })
}

#[cfg(target_os = "macos")]
fn copy_pin_bytes(input: &mut fs::File, output: &mut fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;

    let flags = libc::COPYFILE_DATA | libc::COPYFILE_XATTR;
    if unsafe {
        libc::fcopyfile(
            input.as_raw_fd(),
            output.as_raw_fd(),
            std::ptr::null_mut(),
            flags,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn copy_pin_bytes(input: &mut fs::File, output: &mut fs::File) -> io::Result<()> {
    io::copy(input, output).map(|_| ())
}

#[cfg(windows)]
fn pin_wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;

    path.as_os_str().encode_wide().chain([0]).collect()
}

#[cfg(windows)]
fn stage_pinned_image(
    source: &Path,
    parent: &Path,
    _existing: Option<&fs::File>,
) -> io::Result<StagedPin> {
    use windows_sys::Win32::Storage::FileSystem::CopyFileW;

    let source = pin_wide_path(&fs::canonicalize(source)?);
    let staged = tempfile::Builder::new().make_in(parent, |path| {
        let destination = pin_wide_path(path);
        if unsafe { CopyFileW(source.as_ptr(), destination.as_ptr(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })?;
    Ok(StagedPin {
        path: staged.into_temp_path(),
        _directory: None,
    })
}

#[cfg(windows)]
fn preserve_pin_access(target: &Path, staged: &Path) -> io::Result<()> {
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetFileSecurityW, SetFileSecurityW,
    };

    let target = pin_wide_path(target);
    let staged = pin_wide_path(staged);
    let mut needed = 0;
    unsafe {
        GetFileSecurityW(
            target.as_ptr(),
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut descriptor = vec![0u32; (needed as usize).div_ceil(4)];
    let data = descriptor.as_mut_ptr().cast();
    if unsafe {
        GetFileSecurityW(
            target.as_ptr(),
            DACL_SECURITY_INFORMATION,
            data,
            needed,
            &mut needed,
        )
    } == 0
        || unsafe { SetFileSecurityW(staged.as_ptr(), DACL_SECURITY_INFORMATION, data) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod acl {
    use std::{fs::File, io, os::fd::AsRawFd as _};

    const ACCESS: &std::ffi::CStr = c"system.posix_acl_access";

    pub(super) fn read(file: &File) -> io::Result<Option<Vec<u8>>> {
        let fd = file.as_raw_fd();
        let size = unsafe { libc::fgetxattr(fd, ACCESS.as_ptr(), std::ptr::null_mut(), 0) };
        if size < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENODATA | libc::EOPNOTSUPP) => Ok(None),
                _ => Err(error),
            };
        }
        let mut bytes = vec![0; size as usize];
        let count =
            unsafe { libc::fgetxattr(fd, ACCESS.as_ptr(), bytes.as_mut_ptr().cast(), bytes.len()) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if count != size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(bytes))
    }

    pub(super) fn apply(file: &File, acl: Option<&[u8]>) -> io::Result<()> {
        let fd = file.as_raw_fd();
        let result = match acl {
            Some(bytes) => unsafe {
                libc::fsetxattr(fd, ACCESS.as_ptr(), bytes.as_ptr().cast(), bytes.len(), 0)
            },
            None => unsafe { libc::fremovexattr(fd, ACCESS.as_ptr()) },
        };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if acl.is_none() && error.raw_os_error() == Some(libc::ENODATA) {
            return Ok(());
        }
        Err(error)
    }
}
#[cfg(target_os = "macos")]
mod acl {
    use std::{
        ffi::{c_int, c_void},
        fs::File,
        io,
        os::fd::AsRawFd,
        ptr::NonNull,
    };

    unsafe extern "C" {
        fn acl_get_fd(fd: c_int) -> *mut c_void;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_set_fd(fd: c_int, acl: *mut c_void) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }

    pub(super) struct Acl(NonNull<c_void>);

    impl Drop for Acl {
        fn drop(&mut self) {
            unsafe { acl_free(self.0.as_ptr()) };
        }
    }

    pub(super) fn read(file: &File) -> io::Result<Option<Acl>> {
        if let Some(acl) = NonNull::new(unsafe { acl_get_fd(file.as_raw_fd()) }) {
            return Ok(Some(Acl(acl)));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTSUP) => Ok(None),
            _ => Err(error),
        }
    }

    pub(super) fn apply(file: &File, acl: Option<&Acl>) -> io::Result<()> {
        let empty;
        let acl = match acl {
            Some(acl) => acl,
            None if read(file)?.is_none() => return Ok(()),
            None => {
                empty =
                    Acl(NonNull::new(unsafe { acl_init(0) })
                        .ok_or_else(io::Error::last_os_error)?);
                &empty
            }
        };
        if unsafe { acl_set_fd(file.as_raw_fd(), acl.0.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests;
