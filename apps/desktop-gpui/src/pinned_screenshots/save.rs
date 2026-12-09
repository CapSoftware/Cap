use std::{fs, io, path::Path};

pub(super) fn save_pinned_image(source: &Path, destination: &Path) -> io::Result<()> {
    save_pinned_image_with(source, destination, |parent, existing| {
        stage_pinned_image(source, parent, existing)
    })
}

fn save_pinned_image_with(
    source: &Path,
    destination: &Path,
    stage: impl FnOnce(&Path, Option<&fs::Metadata>) -> io::Result<tempfile::TempPath>,
) -> io::Result<()> {
    if !source.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let target = match fs::symlink_metadata(destination) {
        Ok(meta) if meta.is_symlink() => fs::canonicalize(destination)?,
        Ok(_) => destination.to_path_buf(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = destination.parent().ok_or(io::ErrorKind::InvalidInput)?;
            cap_export::mp4::persist_without_replacing(stage(parent, None)?, destination)?;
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
    let staged = stage(parent, Some(&before))?;
    #[cfg(windows)]
    preserve_pin_access(&target, &staged)?;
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
    staged.persist(target)?;
    Ok(())
}

#[cfg(unix)]
fn stage_pinned_image(
    source: &Path,
    parent: &Path,
    existing: Option<&fs::Metadata>,
) -> io::Result<tempfile::TempPath> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let mut input = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(source)?;
    let meta = input.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    copy_pin_bytes(&mut input, staged.as_file_mut())?;
    if staged.as_file().metadata()?.len() != meta.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let allowed = match existing {
        Some(target) => target.permissions(),
        None => {
            // An empty sibling observes the directory defaults and umask without
            // changing the process mask or exposing an incomplete image.
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(parent)?
                .as_file()
                .metadata()?
                .permissions()
        }
    };
    let mode = meta.permissions().mode() & allowed.mode() & 0o777;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    staged.as_file().sync_all()?;
    Ok(staged.into_temp_path())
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
    _existing: Option<&fs::Metadata>,
) -> io::Result<tempfile::TempPath> {
    use windows_sys::Win32::Storage::FileSystem::CopyFileW;

    let source = pin_wide_path(&fs::canonicalize(source)?);
    let staged = tempfile::Builder::new().make_in(parent, |path| {
        let destination = pin_wide_path(path);
        if unsafe { CopyFileW(source.as_ptr(), destination.as_ptr(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })?;
    Ok(staged.into_temp_path())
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

#[cfg(test)]
mod tests;
