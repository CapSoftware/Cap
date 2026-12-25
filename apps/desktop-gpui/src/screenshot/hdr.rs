use std::path::{Path, PathBuf};

pub fn hdr_capture_supported() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        unsafe extern "C" {
            fn cap_hdr_screenshot_supported() -> bool;
        }
        unsafe { cap_hdr_screenshot_supported() }
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        false
    }
}

pub fn hdr_original_path(png: &Path) -> Option<PathBuf> {
    if png.file_name()? != "original.png" {
        return None;
    }
    let heic = png.with_extension("heic");
    let metadata = heic.symlink_metadata().ok()?;
    (metadata.is_file() && metadata.len() > 0).then_some(heic)
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub fn write_encoded(path: &Path, png: &[u8], heic: Option<&[u8]>) -> std::io::Result<()> {
    use std::io::Write;

    let bundle = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut standard = tempfile::NamedTempFile::new_in(bundle)?;
    standard.write_all(png)?;
    let original = path.with_extension("heic");
    let save_original = |data: &[u8]| -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(bundle)?;
        file.write_all(data)?;
        file.persist_noclobber(&original)?;
        Ok(())
    };
    let saved_hdr = match heic.map(save_original) {
        Some(Ok(())) => true,
        Some(Err(error)) => {
            tracing::warn!("saved only the standard screenshot: {error}");
            false
        }
        None => {
            tracing::warn!("no HDR original available, kept the matching SDR screenshot");
            false
        }
    };
    // Never pair this PNG with an unrelated original that won a name collision.
    if !saved_hdr && hdr_original_path(path).is_some() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    // The library discovers a screenshot as soon as its PNG appears.
    if let Err(error) = standard.persist_noclobber(path) {
        if saved_hdr {
            let _ = std::fs::remove_file(original);
        }
        return Err(error.error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    #[test]
    fn unsupported_platforms_keep_standard_capture() {
        assert!(!hdr_capture_supported());
    }

    #[test]
    fn only_a_complete_original_is_available_for_export() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path();
        let png = bundle.join("original.png");
        let heic = bundle.join("original.heic");
        assert_eq!(hdr_original_path(&png), None);
        fs::create_dir(&heic).unwrap();
        write_encoded(&png, b"standard", Some(b"hdr")).unwrap();
        assert_eq!(fs::read(&png).unwrap(), b"standard");
        assert_eq!(hdr_original_path(&png), None);
        fs::remove_file(&png).unwrap();
        fs::remove_dir(&heic).unwrap();
        fs::write(&heic, []).unwrap();
        assert_eq!(hdr_original_path(&png), None);
        fs::remove_file(&heic).unwrap();
        write_encoded(&png, b"standard", Some(b"hdr")).unwrap();
        assert_eq!(fs::read(&png).unwrap(), b"standard");
        assert_eq!(fs::read(&heic).unwrap(), b"hdr");
        assert_eq!(hdr_original_path(&png).as_ref(), Some(&heic));
        assert_eq!(hdr_original_path(&bundle.join("other.png")), None);
        assert_eq!(fs::read_dir(bundle).unwrap().count(), 2);
    }

    #[test]
    fn a_conflicting_original_cannot_be_paired_with_another_frame() {
        let directory = tempfile::tempdir().unwrap();
        let png = directory.path().join("original.png");
        let heic = png.with_extension("heic");
        fs::write(&heic, b"earlier frame").unwrap();
        for data in [None, Some(b"new hdr".as_slice())] {
            assert_eq!(
                write_encoded(&png, b"new frame", data).unwrap_err().kind(),
                std::io::ErrorKind::AlreadyExists,
            );
            assert!(!png.exists());
            assert_eq!(fs::read(&heic).unwrap(), b"earlier frame");
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn hdr_encode_failure_keeps_the_same_standard_frame() {
        let directory = tempfile::tempdir().unwrap();
        let png = directory.path().join("original.png");
        write_encoded(&png, b"first frame", None).unwrap();
        assert_eq!(fs::read(&png).unwrap(), b"first frame");
        assert_eq!(hdr_original_path(&png), None);
        assert!(write_encoded(&png, b"second frame", Some(b"hdr")).is_err());
        assert_eq!(fs::read(&png).unwrap(), b"first frame");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
