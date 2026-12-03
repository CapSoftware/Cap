//! What the card needs from the OS that gpui does not offer: a native
//! right-click menu (the card window is too small to hold an in-window one)
//! and a file drag into other apps that reports how it ended.

use std::path::Path;

/// One row of the right-click menu, with the card key it shows as its
/// shortcut. `None` is a separator.
pub type MenuRow = Option<(String, Option<super::Key>)>;

/// Shows `rows` at the pointer and returns the picked row's index. Blocks
/// in the menu's own event loop, so call it with no app state borrowed.
#[cfg(target_os = "macos")]
pub fn context_menu(rows: &[MenuRow]) -> Option<usize> {
    mac::context_menu(rows)
}

#[cfg(windows)]
pub fn context_menu_for(hwnd: isize, rows: &[MenuRow]) -> Option<usize> {
    win::context_menu(hwnd, rows)
}

#[cfg(windows)]
pub fn hwnd(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if cfg!(test) {
        return None;
    }
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get())
}

/// How a file drag out of a card ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DragEnded {
    pub card: u64,
    /// Another app took the file.
    pub dropped: bool,
    /// ⌥ was held as it ended: keep the card.
    pub keep: bool,
}

/// Where finished drags are reported. Set up once by the stack.
pub fn drag_events() -> flume::Receiver<DragEnded> {
    drag_channel().1.clone()
}

fn drag_channel() -> &'static (flume::Sender<DragEnded>, flume::Receiver<DragEnded>) {
    static CHANNEL: std::sync::OnceLock<(flume::Sender<DragEnded>, flume::Receiver<DragEnded>)> =
        std::sync::OnceLock::new();
    CHANNEL.get_or_init(flume::unbounded)
}

/// Close All Overlays' question. `None` when cancelled, otherwise whether
/// "Don't ask for confirmation" was ticked (macOS has the box; elsewhere the
/// system dialog has none). Runs its own event loop: call it with no gpui
/// borrow held.
pub fn confirm_close_all() -> Option<bool> {
    use crate::i18n::tr;
    let title = tr::screenshot_card::close_all::title();
    let body = tr::screenshot_card::close_all::body();
    let accept = tr::screenshot_card::close_all::accept();
    let cancel = tr::screenshot_card::close_all::cancel();
    #[cfg(target_os = "macos")]
    {
        mac::confirm_with_dont_ask(title, body, accept, cancel, tr::screenshot_card::close_all::dont_ask())
    }
    #[cfg(not(target_os = "macos"))]
    {
        crate::platform::confirm_dialog(title, body, accept, cancel, true).then_some(false)
    }
}

/// A save panel that starts in `dir` with `name` filled in: Save As begins
/// where Save writes. Linux's panel opens in its usual place.
pub async fn choose_save_path_in(
    dir: &Path,
    name: &str,
    extension: &str,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<Option<std::path::PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        mac::save_panel(dir, name, extension)
    }
    #[cfg(windows)]
    {
        let _ = cx;
        Ok(rfd::FileDialog::new()
            .set_directory(dir)
            .set_file_name(name)
            .add_filter(crate::i18n::tr::dialog::file::export_filter(), &[extension])
            .save_file())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = dir;
        crate::recordings_overlay::choose_save_path(name, extension, cx).await
    }
}

/// Watches for mouse presses anywhere while it lives, in other apps and in
/// Cap's own windows, sending one message per press. Nothing is watched
/// where the platform has no such monitor; the card window still closes
/// the preview on its own presses there.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct ClickWatch {
    #[cfg(target_os = "macos")]
    monitors: Vec<std::ptr::NonNull<objc2::runtime::AnyObject>>,
}

#[cfg(target_os = "macos")]
pub fn watch_clicks_elsewhere(clicked: flume::Sender<()>) -> Option<ClickWatch> {
    use objc2::{class, msg_send, runtime::AnyObject};
    // NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown | NSEventMaskOtherMouseDown
    let mask: u64 = (1 << 1) | (1 << 3) | (1 << 25);
    let elsewhere = {
        let clicked = clicked.clone();
        block2::RcBlock::new(move |_: std::ptr::NonNull<AnyObject>| {
            let _ = clicked.send(());
        })
    };
    // Presses in Cap's own windows; the event goes on as usual.
    let here = block2::RcBlock::new(move |event: std::ptr::NonNull<AnyObject>| -> *mut AnyObject {
        let _ = clicked.send(());
        event.as_ptr()
    });
    let mut monitors = Vec::new();
    unsafe {
        let global: *mut AnyObject = msg_send![
            class!(NSEvent),
            addGlobalMonitorForEventsMatchingMask: mask,
            handler: &*elsewhere
        ];
        let local: *mut AnyObject = msg_send![
            class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: mask,
            handler: &*here
        ];
        for monitor in [global, local] {
            if let Some(monitor) = std::ptr::NonNull::new(monitor) {
                let _: *mut AnyObject = msg_send![monitor.as_ptr(), retain];
                monitors.push(monitor);
            }
        }
    }
    (!monitors.is_empty()).then_some(ClickWatch { monitors })
}

#[cfg(not(target_os = "macos"))]
pub fn watch_clicks_elsewhere(_clicked: flume::Sender<()>) -> Option<ClickWatch> {
    None
}

#[cfg(target_os = "macos")]
impl Drop for ClickWatch {
    fn drop(&mut self) {
        use objc2::{class, msg_send, runtime::AnyObject};
        for monitor in &self.monitors {
            unsafe {
                let _: () = msg_send![class!(NSEvent), removeMonitor: monitor.as_ptr()];
                let _: () = msg_send![monitor.as_ptr(), release];
            }
        }
    }
}

/// Starts dragging `file` out of the card from the mouse event being handled
/// now, with `image` as what follows the pointer. False where the platform
/// has no file drag.
#[cfg(target_os = "macos")]
pub fn begin_file_drag(
    window: &gpui::Window,
    card: u64,
    file: &Path,
    image: &Path,
    size: (f64, f64),
) -> bool {
    mac::begin_file_drag(window, card, file, image, size)
}

#[cfg(windows)]
pub fn begin_file_drag(
    window: &gpui::Window,
    card: u64,
    file: &Path,
    image: &Path,
    size: (f64, f64),
) -> bool {
    use crate::platform::file_drag;
    let Some(hwnd) = hwnd(window) else {
        return false;
    };
    let picture = file_drag::Picture { path: image, size };
    file_drag::begin(hwnd, file, Some(picture), false, move |ended| {
        let _ = drag_channel().0.send(DragEnded {
            card,
            dropped: ended.dropped,
            keep: ended.alt,
        });
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn begin_file_drag(
    _window: &gpui::Window,
    _card: u64,
    _file: &Path,
    _image: &Path,
    _size: (f64, f64),
) -> bool {
    false
}

/// Whether the scroll event being handled now had its direction flipped by
/// natural scrolling. Swipes are read in the device's own direction, so the
/// same finger movement does the same thing whichever way the setting is.
pub fn scroll_inverted() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2::{class, msg_send, runtime::AnyObject};
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let event: *mut AnyObject = msg_send![app, currentEvent];
            if event.is_null() {
                return false;
            }
            // NSEventTypeScrollWheel
            let kind: usize = msg_send![event, type];
            if kind != 22 {
                return false;
            }
            let inverted: bool = msg_send![event, isDirectionInvertedFromDevice];
            inverted
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn drag_supported() -> bool {
    cfg!(any(target_os = "macos", windows))
}

#[cfg(target_os = "macos")]
mod mac {
    use std::{
        path::Path,
        sync::atomic::{AtomicIsize, AtomicU64, Ordering},
    };

    use objc2::{
        ClassType, class, msg_send,
        runtime::{AnyClass, AnyObject, AnyProtocol, ClassBuilder, NSObject, Sel},
        sel,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    use super::{DragEnded, MenuRow, drag_channel};

    /// NSAlert with its suppression box: `None` when cancelled, otherwise
    /// whether the box was ticked. The accept button is the default one.
    pub fn confirm_with_dont_ask(
        title: &str,
        message: &str,
        accept: &str,
        cancel: &str,
        dont_ask: &str,
    ) -> Option<bool> {
        /// `NSAlertFirstButtonReturn`.
        const FIRST_BUTTON: isize = 1000;
        /// `NSAlertStyleWarning`.
        const WARNING: usize = 0;
        unsafe {
            let alert: *mut AnyObject = msg_send![class!(NSAlert), new];
            if alert.is_null() {
                return None;
            }
            let _: () = msg_send![alert, setMessageText: &*NSString::from_str(title)];
            let _: () = msg_send![alert, setInformativeText: &*NSString::from_str(message)];
            let _: () = msg_send![alert, setAlertStyle: WARNING];
            let _: *mut AnyObject = msg_send![alert, addButtonWithTitle: &*NSString::from_str(accept)];
            let _: *mut AnyObject = msg_send![alert, addButtonWithTitle: &*NSString::from_str(cancel)];
            let _: () = msg_send![alert, setShowsSuppressionButton: true];
            let suppression: *mut AnyObject = msg_send![alert, suppressionButton];
            if !suppression.is_null() {
                let _: () = msg_send![suppression, setTitle: &*NSString::from_str(dont_ask)];
            }
            let response: isize = msg_send![alert, runModal];
            let ticked = !suppression.is_null() && {
                let state: isize = msg_send![suppression, state];
                state == 1
            };
            let _: () = msg_send![alert, release];
            (response == FIRST_BUTTON).then_some(ticked)
        }
    }

    /// NSSavePanel in `dir`, suggesting `name`, limited to `extension`.
    pub fn save_panel(
        dir: &std::path::Path,
        name: &str,
        extension: &str,
    ) -> Result<Option<std::path::PathBuf>, String> {
        use objc2_foundation::NSArray;
        unsafe {
            let panel: *mut AnyObject = msg_send![class!(NSSavePanel), savePanel];
            if panel.is_null() {
                return Err("The save dialog is unavailable".to_string());
            }
            let _: () = msg_send![panel, setCanCreateDirectories: true];
            let _: () = msg_send![panel, setNameFieldStringValue: &*NSString::from_str(name)];
            let folder = NSString::from_str(&dir.to_string_lossy());
            let url: *mut AnyObject =
                msg_send![class!(NSURL), fileURLWithPath: &*folder, isDirectory: true];
            if !url.is_null() {
                let _: () = msg_send![panel, setDirectoryURL: url];
            }
            let types = NSArray::from_retained_slice(&[NSString::from_str(extension)]);
            let _: () = msg_send![panel, setAllowedFileTypes: &*types];
            let response: isize = msg_send![panel, runModal];
            if response != 1 {
                return Ok(None);
            }
            let chosen: *mut AnyObject = msg_send![panel, URL];
            if chosen.is_null() {
                return Ok(None);
            }
            let path: *mut NSString = msg_send![chosen, path];
            if path.is_null() {
                return Ok(None);
            }
            Ok(Some(std::path::PathBuf::from((*path).to_string())))
        }
    }

    static PICKED: AtomicIsize = AtomicIsize::new(-1);
    static DRAGGED: AtomicU64 = AtomicU64::new(0);

    const OPTION_KEY_MASK: usize = 1 << 19;

    unsafe extern "C" fn menu_picked(_this: *mut AnyObject, _sel: Sel, item: *mut AnyObject) {
        if item.is_null() {
            return;
        }
        let tag: isize = unsafe { msg_send![item, tag] };
        PICKED.store(tag, Ordering::Release);
    }

    fn menu_target() -> *mut AnyObject {
        static TARGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *TARGET.get_or_init(|| {
            let Some(mut builder) = ClassBuilder::new(c"CapCardMenuTarget", NSObject::class())
            else {
                return AnyClass::get(c"CapCardMenuTarget")
                    .map(|class| {
                        let instance: *mut AnyObject = unsafe { msg_send![class, new] };
                        instance as usize
                    })
                    .unwrap_or(0);
            };
            unsafe {
                builder.add_method(
                    sel!(capCardMenuPicked:),
                    menu_picked as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
                );
            }
            let class = builder.register();
            let instance: *mut AnyObject = unsafe { msg_send![class, new] };
            instance as usize
        }) as *mut AnyObject
    }

    /// The shortcut a row shows. Only shown: the card's keys are held while
    /// the pointer is over it, not while the menu is up.
    fn key_equivalent(key: Option<crate::screenshot_card::Key>) -> (&'static str, usize) {
        use crate::screenshot_card::Key;
        const COMMAND: usize = 1 << 20;
        match key {
            Some(Key::Copy) => ("c", COMMAND),
            Some(Key::Save) => ("s", COMMAND),
            Some(Key::Annotate) => ("e", COMMAND),
            Some(Key::Upload) => ("u", COMMAND),
            Some(Key::Close) => ("w", COMMAND),
            Some(Key::QuickLook) => (" ", 0),
            None => ("", 0),
        }
    }

    pub fn context_menu(rows: &[MenuRow]) -> Option<usize> {
        let target = menu_target();
        if target.is_null() {
            return None;
        }
        PICKED.store(-1, Ordering::Release);
        unsafe {
            let menu: *mut AnyObject = msg_send![class!(NSMenu), new];
            if menu.is_null() {
                return None;
            }
            let _: () = msg_send![menu, setAutoenablesItems: false];
            for (index, row) in rows.iter().enumerate() {
                let item: *mut AnyObject = match row {
                    None => msg_send![class!(NSMenuItem), separatorItem],
                    Some((title, key)) => {
                        let title = NSString::from_str(title);
                        let (equivalent, mask) = key_equivalent(*key);
                        let equivalent = NSString::from_str(equivalent);
                        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
                        let item: *mut AnyObject = msg_send![
                            item,
                            initWithTitle: &*title,
                            action: sel!(capCardMenuPicked:),
                            keyEquivalent: &*equivalent
                        ];
                        let _: () = msg_send![item, setKeyEquivalentModifierMask: mask];
                        let _: () = msg_send![item, setTarget: target];
                        let _: () = msg_send![item, setTag: index as isize];
                        let _: () = msg_send![item, setEnabled: true];
                        let _: *mut AnyObject = msg_send![item, autorelease];
                        item
                    }
                };
                if !item.is_null() {
                    let _: () = msg_send![menu, addItem: item];
                }
            }
            // Opens up and to the right of the click, as the reference's
            // does: the anchor is the menu's top-left corner.
            let pointer: NSPoint = msg_send![class!(NSEvent), mouseLocation];
            let size: NSSize = msg_send![menu, size];
            let location = NSPoint::new(pointer.x, pointer.y + size.height);
            let _: bool = msg_send![
                menu,
                popUpMenuPositioningItem: std::ptr::null_mut::<AnyObject>(),
                atLocation: location,
                inView: std::ptr::null_mut::<AnyObject>()
            ];
            let _: () = msg_send![menu, release];
        }
        usize::try_from(PICKED.swap(-1, Ordering::AcqRel)).ok()
    }

    unsafe extern "C" fn operation_mask(
        _receiver: *mut AnyObject,
        _selector: Sel,
        _session: *mut AnyObject,
        context: isize,
    ) -> usize {
        const OUTSIDE_APPLICATION: isize = 0;
        const COPY_GENERIC: usize = 1 | 4;
        if context == OUTSIDE_APPLICATION {
            COPY_GENERIC
        } else {
            0
        }
    }

    unsafe extern "C" fn drag_ended(
        _receiver: *mut AnyObject,
        _selector: Sel,
        _session: *mut AnyObject,
        _point: NSPoint,
        operation: usize,
    ) {
        let flags: usize = unsafe { msg_send![class!(NSEvent), modifierFlags] };
        let _ = drag_channel().0.send(DragEnded {
            card: DRAGGED.load(Ordering::Acquire),
            dropped: operation != 0,
            keep: flags & OPTION_KEY_MASK != 0,
        });
    }

    fn drag_source() -> *mut AnyObject {
        static SOURCE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *SOURCE.get_or_init(|| {
            let Some(mut builder) = ClassBuilder::new(c"CapCardDragSource", NSObject::class())
            else {
                return 0;
            };
            unsafe {
                builder.add_method(
                    sel!(draggingSession:sourceOperationMaskForDraggingContext:),
                    operation_mask
                        as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, isize) -> usize,
                );
                builder.add_method(
                    sel!(draggingSession:endedAtPoint:operation:),
                    drag_ended
                        as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, NSPoint, usize),
                );
            }
            if let Some(protocol) = AnyProtocol::get(c"NSDraggingSource") {
                builder.add_protocol(protocol);
            }
            let class = builder.register();
            let instance: *mut AnyObject = unsafe { msg_send![class, new] };
            instance as usize
        }) as *mut AnyObject
    }

    pub fn begin_file_drag(
        window: &gpui::Window,
        card: u64,
        file: &Path,
        image: &Path,
        size: (f64, f64),
    ) -> bool {
        let Some(ns) = crate::platform::ns_window(window) else {
            return false;
        };
        let source = drag_source();
        if source.is_null() {
            return false;
        }
        DRAGGED.store(card, Ordering::Release);
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let event: *mut AnyObject = msg_send![app, currentEvent];
            let view: *mut AnyObject = msg_send![&*ns, contentView];
            if event.is_null() || view.is_null() {
                return false;
            }
            let path = NSString::from_str(&file.to_string_lossy());
            let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*path];
            if url.is_null() {
                return false;
            }
            let item: *mut AnyObject = msg_send![class!(NSDraggingItem), alloc];
            let item: *mut AnyObject = msg_send![item, initWithPasteboardWriter: url];
            if item.is_null() {
                return false;
            }
            let image_path = NSString::from_str(&image.to_string_lossy());
            let picture: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let picture: *mut AnyObject = msg_send![picture, initWithContentsOfFile: &*image_path];
            let picture: *mut AnyObject = if picture.is_null() {
                let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
                msg_send![workspace, iconForFile: &*path]
            } else {
                let _: *mut AnyObject = msg_send![picture, autorelease];
                picture
            };
            let (width, height) = size;
            let _: () = msg_send![picture, setSize: NSSize::new(width, height)];
            let location: NSPoint = msg_send![event, locationInWindow];
            let point: NSPoint = msg_send![
                view,
                convertPoint: location,
                fromView: std::ptr::null_mut::<AnyObject>()
            ];
            let frame = NSRect::new(
                NSPoint::new(point.x - width / 2., point.y - height / 2.),
                NSSize::new(width, height),
            );
            let _: () = msg_send![item, setDraggingFrame: frame, contents: picture];
            let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: item];
            let _: () = msg_send![item, release];
            let session: *mut AnyObject = msg_send![
                view,
                beginDraggingSessionWithItems: items,
                event: event,
                source: source
            ];
            if session.is_null() {
                return false;
            }
            let _: () = msg_send![session, setAnimatesToStartingPositionsOnCancelOrFail: true];
            true
        }
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::{
        Foundation::{HWND, POINT},
        UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_SEPARATOR, MF_STRING,
            SetForegroundWindow, TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
        },
    };

    use super::MenuRow;

    pub fn context_menu(hwnd: isize, rows: &[MenuRow]) -> Option<usize> {
        let hwnd = hwnd as HWND;
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            for (index, row) in rows.iter().enumerate() {
                match row {
                    None => {
                        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    }
                    Some((title, key)) => {
                        let label = match key {
                            Some(key) => format!("{title}\t{}", key.chips().join("+").replace("ctrl", "Ctrl")),
                            None => title.clone(),
                        };
                        let wide: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
                        AppendMenuW(menu, MF_STRING, index + 1, wide.as_ptr());
                    }
                }
            }
            let mut point = POINT { x: 0, y: 0 };
            GetCursorPos(&mut point);
            // A popup menu only closes on an outside click once its owner is
            // the foreground window.
            SetForegroundWindow(hwnd);
            let picked = TrackPopupMenuEx(
                menu,
                // Up and to the right of the click.
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                point.x,
                point.y,
                hwnd,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            usize::try_from(picked).ok().filter(|picked| *picked > 0).map(|picked| picked - 1)
        }
    }
}
