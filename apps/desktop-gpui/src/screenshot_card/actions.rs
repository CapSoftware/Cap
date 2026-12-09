//! The card menu's hand-offs to the system: open in another app, email,
//! print, share, and move a saved file to the Trash or Recycle Bin. Each
//! uses the platform's own way, with nothing that asks to control another
//! app.

use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offered {
    /// macOS: a submenu of apps. Windows and Linux: the system's own
    /// chooser.
    pub open_with: bool,
    pub share: bool,
    pub email: bool,
    pub print: bool,
}

pub const OFFERED: Offered = Offered {
    open_with: cfg!(any(target_os = "macos", windows, target_os = "linux")),
    share: cfg!(any(target_os = "macos", windows)),
    email: cfg!(any(target_os = "macos", target_os = "linux")),
    print: cfg!(any(target_os = "macos", windows, target_os = "linux")),
};

/// Moves `path` to the Trash or Recycle Bin. Never deletes for good: where
/// Windows has no Recycle Bin for the drive, nothing happens and the answer
/// says so. Blocking.
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    if !crate::unused_media::has_recycle_bin(path) {
        return Err(crate::i18n::tr::screenshot_card::no_recycle_bin().to_string());
    }
    crate::unused_media::trash_context()
        .delete(path)
        .map_err(|error| error.to_string())
}

/// Whether [`move_to_trash`] can take `path` without deleting it for good.
pub fn can_trash(path: &Path) -> bool {
    #[cfg(windows)]
    {
        crate::unused_media::has_recycle_bin(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}

#[cfg(target_os = "macos")]
pub use mac::{apps_to_open, email, open_in};

#[cfg(windows)]
pub use win::{choose_app, print, share};

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};

    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, sel};
    use objc2_foundation::NSString;

    unsafe fn file_url(path: &Path) -> *mut AnyObject {
        let path = NSString::from_str(&path.to_string_lossy());
        unsafe { msg_send![class!(NSURL), fileURLWithPath: &*path] }
    }

    unsafe fn url_path(url: *mut AnyObject) -> Option<PathBuf> {
        if url.is_null() {
            return None;
        }
        let path: *mut NSString = unsafe { msg_send![url, path] };
        (!path.is_null()).then(|| PathBuf::from(unsafe { &*path }.to_string()))
    }

    /// The apps that open `path`, the default first, by name.
    pub fn apps_to_open(path: &Path) -> Vec<(String, PathBuf)> {
        let mut apps = Vec::new();
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let url = file_url(path);
            if workspace.is_null() || url.is_null() {
                return apps;
            }
            let default = url_path(msg_send![workspace, URLForApplicationToOpenURL: url]);
            let listed: bool =
                msg_send![workspace, respondsToSelector: sel!(URLsForApplicationsToOpenURL:)];
            let mut found: Vec<PathBuf> = default.iter().cloned().collect();
            if listed {
                let urls: *mut AnyObject = msg_send![workspace, URLsForApplicationsToOpenURL: url];
                if !urls.is_null() {
                    let count: usize = msg_send![urls, count];
                    for index in 0..count {
                        let app: *mut AnyObject = msg_send![urls, objectAtIndex: index];
                        if let Some(app) = url_path(app)
                            && !found.contains(&app)
                        {
                            found.push(app);
                        }
                    }
                }
            }
            let files: *mut AnyObject = msg_send![class!(NSFileManager), defaultManager];
            for app in found {
                let at = NSString::from_str(&app.to_string_lossy());
                let name: *mut NSString = msg_send![files, displayNameAtPath: &*at];
                let name = if name.is_null() {
                    app.file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    let name = (&*name).to_string();
                    name.strip_suffix(".app")
                        .map(str::to_string)
                        .unwrap_or(name)
                };
                if !name.is_empty() {
                    apps.push((name, app));
                }
            }
        }
        apps
    }

    /// Opens `path` in the app at `app`.
    pub fn open_in(path: &Path, app: &Path) -> bool {
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return false;
            }
            let file = NSString::from_str(&path.to_string_lossy());
            let app = NSString::from_str(&app.to_string_lossy());
            msg_send![workspace, openFile: &*file, withApplication: &*app]
        }
    }

    /// A new email with `path` attached, through the system's email sharing
    /// service: no script and no permission prompt. False when there is no
    /// email service.
    pub fn email(path: &Path) -> bool {
        unsafe {
            let name = NSString::from_str("com.apple.share.Mail.compose");
            let service: *mut AnyObject =
                msg_send![class!(NSSharingService), sharingServiceNamed: &*name];
            let url = file_url(path);
            if service.is_null() || url.is_null() {
                return false;
            }
            let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: url];
            let able: bool = msg_send![service, canPerformWithItems: items];
            if !able {
                return false;
            }
            let _: () = msg_send![service, performWithItems: items];
        }
        true
    }
}

#[cfg(windows)]
mod win {
    use std::path::Path;

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        text.encode_wide().chain(Some(0)).collect()
    }

    /// The system's Open with chooser for `path`. It opens the file in the
    /// app picked and leaves the default app as it was.
    pub fn choose_app(hwnd: isize, path: &Path) -> bool {
        use windows_sys::Win32::UI::Shell::{
            OAIF_EXEC, OAIF_HIDE_REGISTRATION, OPENASINFO, SHOpenWithDialog,
        };
        let file = wide(path.as_os_str());
        let info = OPENASINFO {
            pcszFile: file.as_ptr(),
            pcszClass: std::ptr::null(),
            oaifInFlags: OAIF_EXEC | OAIF_HIDE_REGISTRATION,
        };
        unsafe { SHOpenWithDialog(hwnd as _, &info) >= 0 }
    }

    /// The system's print dialog for pictures.
    pub fn print(hwnd: isize, path: &Path) -> bool {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let verb = wide(std::ffi::OsStr::new("print"));
        let file = wide(path.as_os_str());
        let result = unsafe {
            ShellExecuteW(
                hwnd as _,
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        result as isize > 32
    }

    /// The Windows share panel for `path`, as an image.
    pub fn share(hwnd: isize, path: &Path, title: &str) -> Result<(), String> {
        use windows::ApplicationModel::DataTransfer::{
            DataRequestedEventArgs, DataTransferManager,
        };
        use windows::Foundation::TypedEventHandler;
        use windows::Storage::StorageFile;
        use windows::Storage::Streams::RandomAccessStreamReference;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::IDataTransferManagerInterop;
        use windows::core::{HSTRING, factory};

        let error = |error: windows::core::Error| error.message().to_string();
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))
            .and_then(|operation| operation.get())
            .map_err(error)?;
        let image = RandomAccessStreamReference::CreateFromFile(&file).map_err(error)?;
        let interop =
            factory::<DataTransferManager, IDataTransferManagerInterop>().map_err(error)?;
        let window = HWND(hwnd as _);
        let manager: DataTransferManager =
            unsafe { interop.GetForWindow(window) }.map_err(error)?;
        let title = HSTRING::from(title);
        // One handler per window at a time: the last share's goes first.
        let token = SHARE_TOKEN.with(|token| token.take());
        if let Some(token) = token {
            let _ = manager.RemoveDataRequested(token);
        }
        let token = manager
            .DataRequested(&TypedEventHandler::<
                DataTransferManager,
                DataRequestedEventArgs,
            >::new(move |_, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let data = args.Request()?.Data()?;
                data.Properties()?.SetTitle(&title)?;
                data.SetBitmap(&image)?;
                Ok(())
            }))
            .map_err(error)?;
        SHARE_TOKEN.with(|cell| cell.set(Some(token)));
        unsafe { interop.ShowShareUIForWindow(window) }.map_err(error)
    }

    thread_local! {
        static SHARE_TOKEN: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
    }
}
