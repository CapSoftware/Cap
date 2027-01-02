//! Copy in the format the Clipboard setting picks: the image, a file, or both
//! on one clipboard item so a paste gets whichever the target app takes.

use std::path::{Path, PathBuf};

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_COPY: AtomicU64 = AtomicU64::new(1);

fn with_latest_copy<T>(action: impl FnOnce(&AtomicU64) -> T) -> T {
    #[cfg(test)]
    {
        // Each GPUI test thread owns a separate clipboard. File IDs still share NEXT_COPY.
        thread_local! {
            static LATEST_COPY: AtomicU64 = const { AtomicU64::new(0) };
        }
        LATEST_COPY.with(action)
    }
    #[cfg(not(test))]
    {
        static LATEST_COPY: AtomicU64 = AtomicU64::new(0);
        action(&LATEST_COPY)
    }
}

/// Copies kept on disk, so a paste of a recent copy still finds its file.
const KEEP_COPIES: usize = 4;

pub(crate) fn copy_text(text: String, cx: &gpui::App) -> bool {
    copy_reserved_text(reserve_copy(), text, cx)
}

pub(crate) fn copy_reserved_text(copy: u64, text: String, cx: &gpui::App) -> bool {
    write_reserved_text(copy, || {
        let item = gpui::ClipboardItem::new_string(text);
        #[cfg(all(target_os = "linux", not(test)))]
        {
            if cap_recording::screenshot::uses_wayland_portal() && cx.active_window().is_none() {
                anyhow::bail!("Cap lost keyboard focus before copying text");
            }
            cx.try_write_to_clipboard(item)
        }
        #[cfg(any(not(target_os = "linux"), test))]
        {
            cx.write_to_clipboard(item);
            Ok(())
        }
    })
}

fn write_reserved_text(copy: u64, write: impl FnOnce() -> anyhow::Result<()>) -> bool {
    if with_latest_copy(|latest| latest.load(Ordering::SeqCst) >= copy) {
        return false;
    }
    if let Err(error) = write() {
        tracing::warn!("copying text failed: {error}");
        return false;
    }
    activate_copy(copy)
}

/// Starts a copy. Copies finish in completion order, not click order, so a
/// copy may only reach the clipboard while it is still the newest.
pub fn begin_copy() -> u64 {
    let copy = reserve_copy();
    activate_copy(copy);
    copy
}

pub(crate) fn reserve_copy() -> u64 {
    NEXT_COPY.fetch_add(1, Ordering::SeqCst)
}

pub(crate) fn activate_copy(copy: u64) -> bool {
    with_latest_copy(|latest| latest.fetch_max(copy, Ordering::SeqCst) < copy)
}

pub fn is_latest(copy: u64) -> bool {
    with_latest_copy(|latest| latest.load(Ordering::SeqCst) == copy)
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ClipboardFiles {
    paths: std::sync::Mutex<Vec<(u64, PathBuf)>>,
}

#[cfg(target_os = "linux")]
impl ClipboardFiles {
    fn write(&self, copy: u64, name: &str, bytes: &[u8]) -> Result<Option<PathBuf>, String> {
        use std::io::Write as _;

        let (path, mut file) =
            crate::linux_private_temp::create_file(name).map_err(|error| error.to_string())?;
        if let Err(error) = file.write_all(bytes) {
            crate::linux_private_temp::remove(&path);
            return Err(error.to_string());
        }

        let mut paths = self.paths.lock().unwrap_or_else(|error| error.into_inner());
        if paths.last().is_some_and(|(newest, _)| *newest >= copy) {
            crate::linux_private_temp::remove(&path);
            return Ok(None);
        }
        if paths.len() == KEEP_COPIES {
            let (_, oldest) = paths.remove(0);
            crate::linux_private_temp::remove(&oldest);
        }
        paths.push((copy, path.clone()));
        Ok(Some(path))
    }
}

#[cfg(target_os = "linux")]
pub fn write_clipboard_file(
    copy: u64,
    name: &str,
    bytes: &[u8],
) -> Result<Option<PathBuf>, String> {
    static FILES: std::sync::LazyLock<ClipboardFiles> =
        std::sync::LazyLock::new(ClipboardFiles::default);
    FILES.write(copy, name, bytes)
}

#[cfg(not(target_os = "linux"))]
pub fn clipboard_dir() -> PathBuf {
    std::env::temp_dir().join("Cap Clipboard")
}

#[cfg(not(target_os = "linux"))]
pub fn write_clipboard_file(copy: u64, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let root = clipboard_dir();
    let dir = root.join(format!("{}-{copy}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    remove_old_copies(&root, copy);
    Ok(path)
}

/// [`write_clipboard_file`] for a file already on disk: a copy (a clone on
/// APFS) instead of writing its bytes again.
#[cfg(not(target_os = "linux"))]
pub fn clone_clipboard_file(copy: u64, name: &str, source: &Path) -> Result<PathBuf, String> {
    let root = clipboard_dir();
    let dir = root.join(format!("{}-{copy}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let path = dir.join(name);
    std::fs::copy(source, &path).map_err(|error| error.to_string())?;
    remove_old_copies(&root, copy);
    Ok(path)
}

#[cfg(not(target_os = "linux"))]
fn remove_old_copies(root: &Path, copy: u64) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let pid = std::process::id().to_string();
    let mut recent = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        match name.split_once('-') {
            Some((owner, number)) if owner == pid => {
                if let Some(id) = number.parse::<u64>().ok().filter(|id| *id <= copy) {
                    recent.push((id, entry.path()));
                }
            }
            _ => {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    recent.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(*id));
    for (_, path) in recent.into_iter().skip(KEEP_COPIES) {
        let _ = std::fs::remove_dir_all(path);
    }
}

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
    #[cfg(target_os = "linux")]
    {
        // One item, so a paste gets the file (text/uri-list) where files are
        // taken and the PNG where images are.
        let path = crate::platform::clipboard_file_path(path)?;
        crate::wayland_clipboard::write(
            gpui::ClipboardItem {
                entries: vec![
                    gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(vec![path].into())),
                    gpui::ClipboardEntry::Image(gpui::Image::from_bytes(
                        gpui::ImageFormat::Png,
                        png.to_vec(),
                    )),
                ],
            },
            cx,
        )
        .map_err(crate::i18n::tr::dialog::clipboard::copy_file)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = path;
        let image = crate::platform::prepare_clipboard_image(png.to_vec())?;
        crate::platform::write_clipboard_image(image, cx)
    }
}

#[cfg(target_os = "macos")]
pub fn write_png_and_tiff(png: &[u8]) -> Result<(), String> {
    mac::write_png_and_tiff(png)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::Path;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{DefinedClass, class, define_class, msg_send};
    use objc2_app_kit::{
        NSPasteboard, NSPasteboardItem, NSPasteboardItemDataProvider, NSPasteboardType,
    };
    use objc2_foundation::{NSArray, NSData, NSObject, NSObjectProtocol, NSString};

    struct TiffIvars {
        png: Retained<NSData>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; the ivar is an
        // immutable NSData.
        #[unsafe(super(NSObject))]
        #[name = "CapClipboardTiffProvider"]
        #[ivars = TiffIvars]
        struct TiffProvider;

        unsafe impl NSObjectProtocol for TiffProvider {}

        // AppKit only takes a provider that declares this protocol.
        unsafe impl NSPasteboardItemDataProvider for TiffProvider {
            /// A paste asked for TIFF, or Cap is quitting and AppKit collects
            /// what it promised: draw it from the copy's PNG now.
            #[unsafe(method(pasteboard:item:provideDataForType:))]
            fn provide(
                &self,
                _pasteboard: Option<&NSPasteboard>,
                item: &NSPasteboardItem,
                kind: &NSPasteboardType,
            ) {
                autoreleasepool(|_| unsafe { set_tiff(&self.ivars().png, item, kind) });
            }
        }
    );

    /// Sets `kind` on `item` to the TIFF drawn from `png`.
    unsafe fn set_tiff(png: &NSData, item: &AnyObject, kind: &NSString) {
        unsafe {
            let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let image: *mut AnyObject = msg_send![image, initWithData: png];
            if let Some(image) = Retained::<AnyObject>::from_raw(image) {
                let tiff: *mut AnyObject = msg_send![&*image, TIFFRepresentation];
                if !tiff.is_null() {
                    let _: Bool = msg_send![item, setData: tiff, forType: kind];
                }
            }
        }
    }

    impl TiffProvider {
        fn new(png: Retained<NSData>) -> Retained<Self> {
            let this = <Self as objc2::AnyThread>::alloc().set_ivars(TiffIvars { png });
            unsafe { msg_send![super(this), init] }
        }
    }

    thread_local! {
        /// The provider behind the clipboard's TIFF, alive until the next copy.
        static TIFF_PROVIDER: RefCell<Option<Retained<TiffProvider>>> =
            const { RefCell::new(None) };
    }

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

            // Plenty of apps only read TIFF images off the clipboard. It is
            // promised, and drawn from the PNG only when a paste asks for it
            // or when Cap quits, so a copy never decodes the image on the main
            // thread. Should AppKit refuse the promise, it is drawn now.
            let provider = TiffProvider::new(data.clone());
            let tiff_type = NSString::from_str("public.tiff");
            let types = NSArray::from_slice(&[&*tiff_type]);
            let promised: Bool = msg_send![&*item, setDataProvider: &*provider, forTypes: &*types];
            if promised.as_bool() {
                TIFF_PROVIDER.with(|slot| *slot.borrow_mut() = Some(provider));
            } else {
                set_tiff(&data, &item, &tiff_type);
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

    pub fn write_png_and_tiff(png: &[u8]) -> Result<(), String> {
        autoreleasepool(|_| unsafe {
            let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pasteboard.is_null() {
                return Err(crate::i18n::tr::dialog::clipboard::unavailable().into());
            }
            let item: *mut AnyObject = msg_send![class!(NSPasteboardItem), new];
            let item: Retained<AnyObject> =
                Retained::from_raw(item).ok_or("Failed to create a clipboard item")?;

            let data = NSData::with_bytes(png);
            let png_type = NSString::from_str("public.png");
            let _: Bool = msg_send![&*item, setData: &*data, forType: &*png_type];

            let provider = TiffProvider::new(data.clone());
            let tiff_type = NSString::from_str("public.tiff");
            let types = NSArray::from_slice(&[&*tiff_type]);
            let promised: Bool = msg_send![&*item, setDataProvider: &*provider, forTypes: &*types];
            if promised.as_bool() {
                TIFF_PROVIDER.with(|slot| *slot.borrow_mut() = Some(provider));
            } else {
                set_tiff(&data, &item, &tiff_type);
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

    #[cfg(test)]
    mod tests {
        use super::*;

        /// AppKit only keeps a provider that declares the data provider
        /// protocol; without it the TIFF would quietly be missing.
        #[test]
        fn appkit_takes_the_tiff_promise() {
            autoreleasepool(|_| unsafe {
                let item: *mut AnyObject = msg_send![class!(NSPasteboardItem), new];
                let item: Retained<AnyObject> = Retained::from_raw(item).unwrap();
                let provider = TiffProvider::new(NSData::with_bytes(b"png"));
                let tiff_type = NSString::from_str("public.tiff");
                let types = NSArray::from_slice(&[&*tiff_type]);
                let promised: Bool =
                    msg_send![&*item, setDataProvider: &*provider, forTypes: &*types];
                assert!(promised.as_bool());
            });
        }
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

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_copies_keep_their_names_in_separate_private_folders() {
        use std::os::unix::fs::PermissionsExt as _;

        let files = ClipboardFiles::default();
        let root = crate::linux_private_temp::root().unwrap();
        let first = files.write(1, "same.png", b"one").unwrap().unwrap();
        let second = files.write(2, "same.png", b"two").unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        for path in [first, second] {
            let folder = path.parent().unwrap();
            assert_eq!(folder.parent(), Some(root.as_path()));
            assert_eq!(
                folder.metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(path.file_name().unwrap(), "same.png");
            crate::linux_private_temp::remove(&path);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_clipboard_files_expire_in_click_order() {
        let files = ClipboardFiles::default();
        let save = |copy| files.write(copy, "same.png", b"image").unwrap();
        let first = save(1).unwrap();
        let second = save(2).unwrap();
        let fourth = save(4).unwrap();
        assert!(first.exists());
        let fifth = save(50).unwrap();
        assert!(first.exists());
        let sixth = save(100).unwrap();
        assert!(!first.exists());
        assert!(save(1).is_none());
        assert!(save(3).is_none());
        for path in [second, fourth, fifth, sixth] {
            assert_eq!(std::fs::read(&path).unwrap(), b"image");
            crate::linux_private_temp::remove(&path);
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn each_copy_gets_its_own_file_and_old_ones_are_cleared() {
        let base = 1_000_000;
        let first = write_clipboard_file(base, "same.png", b"one").unwrap();
        let second = write_clipboard_file(base + 1, "same.png", b"two").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        let third = write_clipboard_file(base + 50, "same.png", b"three").unwrap();
        let fourth = write_clipboard_file(base + 100, "same.png", b"four").unwrap();
        assert!(first.exists());
        let fifth = write_clipboard_file(base + 200, "same.png", b"five").unwrap();
        assert!(!first.exists());
        for path in [second, third, fourth, fifth] {
            assert!(path.exists());
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn a_failed_text_write_does_not_claim_the_clipboard() {
        let text = reserve_copy();
        assert!(!write_reserved_text(text, || anyhow::bail!("no focus")));
        assert!(!is_latest(text));
    }

    #[test]
    fn only_the_newest_copy_may_write() {
        let older = begin_copy();
        let newer = begin_copy();
        assert!(newer > older);
        assert!(!is_latest(older));
        assert!(is_latest(newer));
    }

    #[test]
    fn another_test_thread_cannot_supersede_a_pending_copy() {
        let pending = reserve_copy();
        let other = std::thread::spawn(begin_copy).join().unwrap();
        assert!(other > pending);
        assert!(activate_copy(pending));
        assert!(is_latest(pending));
    }
}
