use std::{fs::File, io, mem::offset_of, os::windows::fs::MetadataExt};

use ::windows::Win32::{
    Foundation::{
        ERROR_CALL_NOT_IMPLEMENTED, ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION,
        ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, WIN32_ERROR,
    },
    Storage::FileSystem::{
        FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_NORMAL, FILE_STREAM_INFO,
        FileStreamInfo, GetFileInformationByHandleEx, GetVolumeInformationByHandleW,
    },
    System::SystemServices::FILE_NAMED_STREAMS,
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
    use ::windows::Win32::{
        Foundation::ERROR_MORE_DATA, System::SystemServices::FILE_FILE_COMPRESSION,
    };
    use std::{fs, path::Path, process::Command};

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
