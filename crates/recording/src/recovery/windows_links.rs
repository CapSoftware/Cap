use std::io;

#[cfg(windows)]
use std::{fs::File, os::windows::io::AsRawHandle, path::Path};
#[cfg(windows)]
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_STANDARD_INFO,
        FileStandardInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetVolumeInformationByHandleW,
    },
};

#[cfg(windows)]
pub fn check_recording_folder(folder: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE,
    };

    let file = File::options()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | DELETE.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(folder.join(format!(".cap-{}.tmp", uuid::Uuid::new_v4())))?;
    check_handle(&file, true)
}

#[cfg(windows)]
pub(super) fn check_file(file: &File) -> io::Result<()> {
    check_handle(file, false)
}

#[cfg(windows)]
fn check_handle(file: &File, delete_on_close: bool) -> io::Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(io::Error::other)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Recording file is a reparse point",
        ));
    }
    check_links(
        info.nNumberOfLinks,
        || {
            let mut standard = FILE_STANDARD_INFO::default();
            unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    FileStandardInfo,
                    std::ptr::from_mut(&mut standard).cast(),
                    std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
                )
            }
            .map_err(io::Error::other)?;
            if standard.Directory || (standard.DeletePending && !delete_on_close) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Recording file is unavailable",
                ));
            }
            Ok(standard.NumberOfLinks)
        },
        || {
            let mut flags = 0;
            unsafe {
                GetVolumeInformationByHandleW(handle, None, None, None, Some(&mut flags), None)
            }
            .map_err(io::Error::other)?;
            Ok(flags)
        },
    )
}

fn check_links(
    count: u32,
    standard_count: impl FnOnce() -> io::Result<u32>,
    volume_flags: impl FnOnce() -> io::Result<u32>,
) -> io::Result<()> {
    const FILE_SUPPORTS_HARD_LINKS: u32 = 0x0040_0000;

    // A virtual drive can omit the count. Only consult the same open handle,
    // and never override positive evidence of more than one link.
    let count = if count == 0 { standard_count()? } else { count };
    match count {
        1 => Ok(()),
        0 => {
            let flags = volume_flags()?;
            if flags != 0 && flags & FILE_SUPPORTS_HARD_LINKS == 0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Windows reported zero links for a recording file",
                ))
            }
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Recording file has {count} hard links"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_link_counts_do_not_need_volume_information() {
        let check = |n| check_links(n, || panic!(), || panic!());
        check(1).unwrap();
        for count in [2, 3, u32::MAX] {
            assert!(check(count).unwrap_err().to_string().contains("hard links"));
        }
    }

    #[test]
    fn missing_count_requires_a_single_link_or_a_volume_without_hard_links() {
        check_links(0, || Ok(1), || panic!()).unwrap();
        assert!(check_links(0, || Ok(2), || panic!()).is_err());
        check_links(0, || Ok(0), || Ok(0x0000_0002)).unwrap();
        for flags in [0, 0x0040_0000, 0x0040_0002] {
            assert!(check_links(0, || Ok(0), || Ok(flags)).is_err());
        }
        assert!(check_links(0, || Err(io::ErrorKind::Unsupported.into()), || panic!()).is_err());
        assert!(check_links(0, || Ok(0), || Err(io::ErrorKind::Unsupported.into())).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn folder_check_leaves_no_files_and_does_not_approve_later_hard_links() {
        let folder = tempfile::tempdir().unwrap();
        check_recording_folder(folder.path()).unwrap();
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        let path = folder.path().join("recording-meta.json");
        std::fs::write(&path, b"original").unwrap();
        check_file(&File::open(&path).unwrap()).unwrap();
        std::fs::hard_link(&path, folder.path().join("second")).unwrap();
        assert!(check_file(&File::open(&path).unwrap()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }
}
