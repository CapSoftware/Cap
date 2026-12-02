//! Copy in the format the Clipboard setting picks: the image, a file, or both
//! on one clipboard item so a paste gets whichever the target app takes.

use std::path::{Path, PathBuf};

/// Where copied files live until the next copy replaces them.
pub fn clipboard_dir() -> PathBuf {
    std::env::temp_dir().join("Cap Clipboard")
}

/// Clears earlier copies, then writes `bytes` as `name` in [`clipboard_dir`].
pub fn write_clipboard_file(name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = clipboard_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    Ok(path)
}

/// The file and the PNG image as one clipboard entry.
pub fn write_file_and_image(path: &Path, png: &[u8], cx: &gpui::App) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        mac::write_file_and_image(path, png)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = cx;
        windows::write_file_and_image(path, png)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        let image = crate::platform::prepare_clipboard_image(png.to_vec())?;
        crate::platform::write_clipboard_image(image, cx)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSData, NSString};

    pub fn write_file_and_image(path: &Path, png: &[u8]) -> Result<(), String> {
        let path = path
            .to_str()
            .ok_or("The clipboard file path is not valid Unicode")?;
        autoreleasepool(|_| unsafe {
            let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pasteboard.is_null() {
                return Err(crate::i18n::tr::dialog::clipboard::unavailable().into());
            }
            let item: *mut AnyObject = msg_send![class!(NSPasteboardItem), new];
            let item: Retained<AnyObject> =
                Retained::from_raw(item).ok_or("Failed to create a clipboard item")?;

            let ns_path = NSString::from_str(path);
            let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*ns_path];
            if url.is_null() {
                return Err("Failed to build file URL".into());
            }
            let url_string: *mut AnyObject = msg_send![url, absoluteString];
            let file_type = NSString::from_str("public.file-url");
            let _: Bool = msg_send![&*item, setString: url_string, forType: &*file_type];

            let data = NSData::with_bytes(png);
            let png_type = NSString::from_str("public.png");
            let _: Bool = msg_send![&*item, setData: &*data, forType: &*png_type];

            // Plenty of apps only read TIFF images off the clipboard.
            let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let image: *mut AnyObject = msg_send![image, initWithData: &*data];
            if let Some(image) = Retained::<AnyObject>::from_raw(image) {
                let tiff: *mut AnyObject = msg_send![&*image, TIFFRepresentation];
                if !tiff.is_null() {
                    let tiff_type = NSString::from_str("public.tiff");
                    let _: Bool = msg_send![&*item, setData: tiff, forType: &*tiff_type];
                }
            }

            let objects: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*item];
            let _: isize = msg_send![pasteboard, clearContents];
            let ok: Bool = msg_send![pasteboard, writeObjects: objects];
            if ok.as_bool() {
                Ok(())
            } else {
                Err(crate::i18n::tr::dialog::clipboard::copy_image_failed().into())
            }
        })
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::path::Path;

    pub fn write_file_and_image(path: &Path, png: &[u8]) -> Result<(), String> {
        use clipboard_rs::common::RustImage;
        use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext, RustImageData};

        let path = path
            .to_str()
            .ok_or("The clipboard file path is not valid Unicode")?;
        let image = RustImageData::from_bytes(png)
            .map_err(|error| format!("Could not load the clipboard image: {error}"))?;
        ClipboardContext::new()
            .map_err(crate::i18n::tr::dialog::clipboard::unavailable_error)?
            .set(vec![
                ClipboardContent::Files(vec![path.to_owned()]),
                ClipboardContent::Image(image),
            ])
            .map_err(crate::i18n::tr::dialog::clipboard::copy_image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_files_replace_the_previous_copy() {
        let first = write_clipboard_file("test-first-copy.png", b"one").unwrap();
        assert!(first.is_file());
        let second = write_clipboard_file("test-second-copy.png", b"two").unwrap();
        assert!(!first.exists());
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        let _ = std::fs::remove_file(second);
    }
}
