use std::{fs::File, io};

fn unsafe_access() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Cap cannot preserve the access permissions on this agent configuration. Use manual setup instead.",
    )
}

#[cfg(unix)]
pub(super) fn check(staged: &File, original: Option<&File>) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    if has_acl(staged)? {
        return Err(unsafe_access());
    }
    if let Some(original) = original {
        let before = original.metadata()?;
        let after = staged.metadata()?;
        if before.uid() != after.uid()
            || before.gid() != after.gid()
            || before.mode() & 0o7000 != 0
            || has_acl(original)?
        {
            return Err(unsafe_access());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn has_acl(file: &File) -> io::Result<bool> {
    use std::{ffi::c_void, os::fd::AsRawFd};

    unsafe extern "C" {
        fn acl_get_fd(fd: libc::c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }

    let acl = unsafe { acl_get_fd(file.as_raw_fd()) };
    if !acl.is_null() {
        unsafe { acl_free(acl) };
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::ENOTSUP) => Ok(false),
        _ => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn has_acl(file: &File) -> io::Result<bool> {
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
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENODATA | libc::EOPNOTSUPP) => Ok(false),
        _ => Err(error),
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn has_acl(_: &File) -> io::Result<bool> {
    Err(unsafe_access())
}

#[cfg(windows)]
pub(super) fn check(staged: &File, original: Option<&File>) -> io::Result<()> {
    if let Some(original) = original
        && security_descriptor(original)? != security_descriptor(staged)?
    {
        return Err(unsafe_access());
    }
    Ok(())
}

#[cfg(windows)]
fn security_descriptor(file: &File) -> io::Result<Vec<u32>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity,
        OWNER_SECURITY_INFORMATION,
    };

    let info = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let handle = file.as_raw_handle();
    let mut size = 0;
    unsafe { GetKernelObjectSecurity(handle, info, std::ptr::null_mut(), 0, &mut size) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut data = vec![0u32; (size as usize).div_ceil(4)];
    if unsafe { GetKernelObjectSecurity(handle, info, data.as_mut_ptr().cast(), size, &mut size) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    use super::{check, has_acl};
    use crate::mcp::write_config;
    use std::{fs, path::Path};
    #[cfg(target_os = "linux")]
    use std::{fs::File, io};

    #[cfg(target_os = "macos")]
    fn restrict(path: &Path) {
        assert!(
            std::process::Command::new("/bin/chmod")
                .args(["+a", "user:nobody deny read"])
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }

    #[cfg(windows)]
    fn restrict(path: &Path) {
        assert!(
            std::process::Command::new("icacls")
                .arg(path)
                .args(["/deny", "*S-1-5-32-546:(R)"])
                .status()
                .unwrap()
                .success()
        );
    }

    #[cfg(target_os = "linux")]
    fn restrict(path: &Path) {
        use std::os::fd::AsRawFd;
        let file = File::open(path).unwrap();
        let mut rules = 2u32.to_le_bytes().to_vec();
        for (tag, rights, id) in [
            (1u16, 6u16, u32::MAX),
            (2, 0, 65534),
            (4, 4, u32::MAX),
            (16, 4, u32::MAX),
            (32, 4, u32::MAX),
        ] {
            rules.extend(tag.to_le_bytes());
            rules.extend(rights.to_le_bytes());
            rules.extend(id.to_le_bytes());
        }
        let result = unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                c"system.posix_acl_access".as_ptr(),
                rules.as_ptr().cast(),
                rules.len(),
                0,
            )
        };
        assert_eq!(result, 0, "{}", io::Error::last_os_error());
    }

    #[test]
    fn a_custom_acl_cannot_be_replaced_by_directory_defaults() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        fs::write(&path, b"private").unwrap();
        restrict(&path);
        let err = write_config(&path, Some(b"private"), b"replacement").unwrap_err();
        assert!(err.contains("access permissions"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"private");
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reject_inherited_access_before_writing_any_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        fs::write(&path, b"private").unwrap();
        assert!(
            std::process::Command::new("/bin/chmod")
                .args(["+a", "everyone allow read,file_inherit"])
                .arg(root.path())
                .status()
                .unwrap()
                .success()
        );
        let staged = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        assert!(has_acl(staged.as_file()).unwrap());
        assert!(check(staged.as_file(), None).is_err());
        assert!(write_config(&path, Some(b"private"), b"replacement").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"private");
        assert!(write_config(&root.path().join("new"), None, b"new").is_err());
        assert!(!root.path().join("new").exists());
    }
}
