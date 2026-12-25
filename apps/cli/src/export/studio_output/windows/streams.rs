use std::{fs::File, io, mem::offset_of, os::windows::fs::MetadataExt, ptr};

use ::windows::Wdk::Storage::FileSystem::{
    FILE_EA_INFORMATION, FileEaInformation, NtQueryInformationFile,
};
use ::windows::Win32::{
    Foundation::{
        ERROR_CALL_NOT_IMPLEMENTED, ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION,
        ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, NTSTATUS, STATUS_EAS_NOT_SUPPORTED,
        STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER,
        STATUS_NO_EAS_ON_FILE, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
        WIN32_ERROR,
    },
    Storage::FileSystem::{
        FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_NORMAL, FILE_STREAM_INFO,
        FileStreamInfo, GetFileInformationByHandleEx, GetVolumeInformationByHandleW,
    },
    System::{
        IO::IO_STATUS_BLOCK,
        SystemServices::{FILE_NAMED_STREAMS, FILE_SUPPORTS_EXTENDED_ATTRIBUTES},
    },
};

use super::handle;

fn volume_flags(file: &File) -> io::Result<u32> {
    let mut flags = 0;
    unsafe {
        GetVolumeInformationByHandleW(handle(file), None, None, None, Some(&mut flags), None)?;
    }
    Ok(flags)
}

fn no_streams(error: Option<WIN32_ERROR>, volume: impl FnOnce() -> io::Result<u32>) -> bool {
    match error {
        Some(ERROR_HANDLE_EOF) => true,
        Some(
            ERROR_INVALID_PARAMETER
            | ERROR_INVALID_FUNCTION
            | ERROR_NOT_SUPPORTED
            | ERROR_CALL_NOT_IMPLEMENTED,
        ) => volume().is_ok_and(|flags| flags & FILE_NAMED_STREAMS == 0),
        _ => false,
    }
}

fn check_ea_result(
    status: NTSTATUS,
    bytes: usize,
    size: u32,
    volume: impl Fn() -> io::Result<u32>,
) -> io::Result<()> {
    match status {
        STATUS_SUCCESS if bytes == size_of::<FILE_EA_INFORMATION>() => {
            if size != 0 {
                return Err(io::Error::other(
                    "Existing file has extended attributes. Choose a new export path.",
                ));
            }
            Ok(())
        }
        STATUS_NO_EAS_ON_FILE => Ok(()),
        STATUS_EAS_NOT_SUPPORTED
        | STATUS_INVALID_DEVICE_REQUEST
        | STATUS_INVALID_INFO_CLASS
        | STATUS_INVALID_PARAMETER
        | STATUS_NOT_IMPLEMENTED
        | STATUS_NOT_SUPPORTED
            if volume().is_ok_and(|flags| flags & FILE_SUPPORTS_EXTENDED_ATTRIBUTES == 0) =>
        {
            Ok(())
        }
        _ => Err(io::Error::other(format!(
            "Cannot verify extended attributes. Choose a new export path. {status:?} ({bytes} bytes)"
        ))),
    }
}

fn check_extended_attributes(original: &File) -> io::Result<()> {
    // FileStreamInfo omits NTFS extended attributes, including WSL metadata.
    let mut info = FILE_EA_INFORMATION::default();
    let mut io_status = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtQueryInformationFile(
            handle(original),
            &mut io_status,
            ptr::from_mut(&mut info).cast(),
            size_of_val(&info) as u32,
            FileEaInformation,
        )
    };
    check_ea_result(status, io_status.Information, info.EaSize, || {
        volume_flags(original)
    })
}

pub(super) fn check(original: &File, replacement: &File) -> io::Result<()> {
    let changed =
        original.metadata()?.file_attributes() ^ replacement.metadata()?.file_attributes();
    if changed & FILE_ATTRIBUTE_COMPRESSED.0 != 0 {
        return Err(io::Error::other(
            "Cannot preserve file compression. Choose a new export path.",
        ));
    }

    if changed & !(FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_NORMAL).0 != 0 {
        return Err(io::Error::other(
            "Cannot preserve file attributes. Choose a new export path.",
        ));
    }

    check_extended_attributes(original)?;

    // FileStreamInfo works over SMB. Only consult volume capabilities if the
    // provider cannot enumerate streams, since SMB may not support that query.
    #[repr(align(8))]
    struct Buffer([u16; 512]);
    let mut buffer = Buffer([0; 512]);
    let result = unsafe {
        GetFileInformationByHandleEx(
            handle(original),
            FileStreamInfo,
            buffer.0.as_mut_ptr().cast(),
            size_of::<Buffer>() as u32,
        )
    };
    if let Err(error) = result {
        if no_streams(WIN32_ERROR::from_error(&error), || volume_flags(original)) {
            return Ok(());
        }
        return Err(io::Error::other(format!(
            "Cannot verify alternate data streams. Choose a new export path. {error}"
        )));
    }

    // A file with only the unnamed stream can have either spelling. A second
    // entry always means that replacing this file would discard metadata.
    let first = unsafe { &*buffer.0.as_ptr().cast::<FILE_STREAM_INFO>() };
    let start = offset_of!(FILE_STREAM_INFO, StreamName) / size_of::<u16>();
    let default_name = &buffer.0[start..start + "::$DATA".len()];
    if first.NextEntryOffset == 0
        && (first.StreamNameLength == 0
            || (first.StreamNameLength as usize == size_of_val(default_name)
                && default_name.iter().copied().eq("::$DATA".encode_utf16())))
    {
        return Ok(());
    }
    Err(io::Error::other(
        "Existing file has alternate data streams. Choose a new export path.",
    ))
}

#[cfg(test)]
mod tests {
    use super::super::Stage;
    use super::*;
    use ::windows::Wdk::Storage::FileSystem::{NtQueryEaFile, NtSetEaFile};
    use ::windows::Win32::{
        Foundation::{
            ERROR_MORE_DATA, STATUS_ACCESS_DENIED, STATUS_BUFFER_OVERFLOW, STATUS_EA_CORRUPT_ERROR,
            STATUS_PENDING,
        },
        System::SystemServices::FILE_FILE_COMPRESSION,
    };
    use std::{fs, path::Path, process::Command};

    #[test]
    fn extended_attribute_query_errors_fail_closed() {
        let bytes = size_of::<FILE_EA_INFORMATION>();
        check_ea_result(STATUS_SUCCESS, bytes, 0, || unreachable!()).unwrap();
        check_ea_result(STATUS_NO_EAS_ON_FILE, 0, 0, || unreachable!()).unwrap();
        assert!(check_ea_result(STATUS_SUCCESS, bytes, 1, || unreachable!()).is_err());
        for incomplete in [0, bytes - 1, bytes + 1] {
            assert!(check_ea_result(STATUS_SUCCESS, incomplete, 0, || unreachable!()).is_err());
        }
        for status in [
            STATUS_ACCESS_DENIED,
            STATUS_BUFFER_OVERFLOW,
            STATUS_EA_CORRUPT_ERROR,
            STATUS_PENDING,
        ] {
            assert!(check_ea_result(status, bytes, 0, || unreachable!()).is_err());
        }
        for status in [
            STATUS_EAS_NOT_SUPPORTED,
            STATUS_INVALID_DEVICE_REQUEST,
            STATUS_INVALID_INFO_CLASS,
            STATUS_INVALID_PARAMETER,
            STATUS_NOT_IMPLEMENTED,
            STATUS_NOT_SUPPORTED,
        ] {
            check_ea_result(status, 0, 0, || Ok(FILE_NAMED_STREAMS)).unwrap();
            assert!(
                check_ea_result(status, 0, 0, || Ok(FILE_SUPPORTS_EXTENDED_ATTRIBUTES)).is_err()
            );
            assert!(
                check_ea_result(status, 0, 0, || Err(io::Error::other("unknown volume"))).is_err()
            );
        }
    }

    #[test]
    fn clean_files_allow_replacement() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("clean.mp4");
        fs::write(&output, b"original").unwrap();
        let mut stage = Stage::create(root.path(), "mp4").unwrap();
        stage
            .expect_original(&File::open(&output).unwrap())
            .unwrap();
        fs::write(stage.path(), b"replacement").unwrap();
        stage.publish(&output, true).unwrap();
        assert_eq!(fs::read(output).unwrap(), b"replacement");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn replacement_refuses_ntfs_extended_attributes() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("metadata.mp4");
        fs::write(&output, b"original").unwrap();
        let original = File::options()
            .read(true)
            .write(true)
            .open(&output)
            .unwrap();
        if volume_flags(&original).unwrap() & FILE_SUPPORTS_EXTENDED_ATTRIBUTES == 0 {
            eprintln!("Skipping extended attribute test on an unsupported volume");
            return;
        }

        #[repr(align(4))]
        struct Ea([u8; 20]);
        let attribute = Ea(*b"\0\0\0\0\0\x07\x04\0CAPTEST\0\x01\0\x02\0");
        let mut io_status = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtSetEaFile(
                handle(&original),
                &mut io_status,
                attribute.0.as_ptr().cast(),
                attribute.0.len() as u32,
            )
        };
        assert_eq!(status, STATUS_SUCCESS);
        drop(original);

        let mut stage = Stage::create(root.path(), "mp4").unwrap();
        stage
            .expect_original(&File::open(&output).unwrap())
            .unwrap();
        fs::write(stage.path(), b"replacement").unwrap();
        let error = stage.publish(&output, true).unwrap_err();
        assert!(
            error.to_string().contains("has extended attributes"),
            "{error}"
        );
        assert_eq!(fs::read(&output).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);

        let original = File::open(&output).unwrap();
        let mut readback = Ea([0; 20]);
        let status = unsafe {
            NtQueryEaFile(
                handle(&original),
                &mut io_status,
                readback.0.as_mut_ptr().cast(),
                readback.0.len() as u32,
                true,
                None,
                0,
                None,
                true,
            )
        };
        assert_eq!(status, STATUS_SUCCESS);
        assert_eq!(io_status.Information, attribute.0.len());
        assert_eq!(readback.0, attribute.0);
    }

    #[test]
    fn unsupported_queries_require_a_volume_without_named_streams() {
        assert!(no_streams(Some(ERROR_HANDLE_EOF), || unreachable!()));
        assert!(no_streams(Some(ERROR_NOT_SUPPORTED), || Ok(0)));
        assert!(!no_streams(Some(ERROR_INVALID_PARAMETER), || Ok(
            FILE_NAMED_STREAMS
        )));
        assert!(!no_streams(Some(ERROR_NOT_SUPPORTED), || Err(
            io::Error::other("unknown volume")
        )));
        assert!(!no_streams(Some(ERROR_MORE_DATA), || Ok(0)));
    }

    #[test]
    fn replacement_preserves_notes_and_zone_identifiers_by_refusing_overwrite() {
        let root = tempfile::tempdir().unwrap();
        for (name, data) in [
            ("notes", b"private".as_slice()),
            ("Zone.Identifier", b"[ZoneTransfer]\r\nZoneId=3\r\n"),
        ] {
            let output = root.path().join(format!("{name}.mp4"));
            fs::write(&output, b"original").unwrap();
            if volume_flags(&File::open(&output).unwrap()).unwrap() & FILE_NAMED_STREAMS == 0 {
                return;
            }
            let mut stream = output.as_os_str().to_owned();
            stream.push(":");
            stream.push(name);
            fs::write(&stream, data).unwrap();
            let mut stage = Stage::create(root.path(), "mp4").unwrap();
            stage
                .expect_original(&File::open(&output).unwrap())
                .unwrap();
            fs::write(stage.path(), b"replacement").unwrap();
            let error = stage.publish(&output, true).unwrap_err();
            assert!(
                error.to_string().contains("alternate data streams"),
                "{error}"
            );
            assert_eq!(fs::read(output).unwrap(), b"original");
            assert_eq!(fs::read(stream).unwrap(), data);
        }
    }

    #[test]
    fn an_overwrite_cannot_unhide_a_video() {
        use ::windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
        use std::{io::Write, os::windows::fs::OpenOptionsExt};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("hidden.mp4");
        File::options()
            .write(true)
            .create_new(true)
            .attributes(FILE_ATTRIBUTE_HIDDEN.0)
            .open(&path)
            .unwrap()
            .write_all(b"private")
            .unwrap();
        let mut stage = Stage::create(root.path(), "mp4").unwrap();
        stage.expect_original(&File::open(&path).unwrap()).unwrap();
        fs::write(stage.path(), b"replacement").unwrap();
        let error = stage.publish(&path, true).unwrap_err();
        assert!(error.to_string().contains("new export path"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), b"private");
        assert_ne!(
            fs::metadata(path).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0,
            0
        );
    }

    #[test]
    fn compression_must_match_before_replacement() {
        let root = tempfile::tempdir().unwrap();
        let plain = root.path().join("plain.mp4");
        let compressed = root.path().join("compressed.mp4");
        fs::write(&plain, b"plain").unwrap();
        if volume_flags(&File::open(&plain).unwrap()).unwrap() & FILE_FILE_COMPRESSION == 0 {
            return;
        }
        fs::write(&compressed, vec![0; 65536]).unwrap();
        let system = std::env::var_os("SystemRoot").unwrap();
        let compact = Path::new(&system).join("System32").join("compact.exe");
        for (flag, path) in [("/u", &plain), ("/c", &compressed)] {
            let result = Command::new(&compact)
                .args([flag, "/f", "/q"])
                .arg(path)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        let plain = File::open(plain).unwrap();
        let compressed = File::open(compressed).unwrap();
        check(&plain, &plain).unwrap();
        check(&compressed, &compressed).unwrap();
        assert!(check(&compressed, &plain).is_err());
        assert!(check(&plain, &compressed).is_err());
    }
}
