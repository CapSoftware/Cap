//! Win32 pieces of a pin: its right-click menu and the pointer.

use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_GRAYED,
        MF_SEPARATOR, MF_STRING, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, TrackPopupMenu,
    },
};

use super::MenuRow;

/// Show `rows` at the pointer and return the picked row's id. Blocks while
/// the menu is open, so the caller holds no gpui borrow.
pub fn show_menu(hwnd: isize, rows: &[MenuRow]) -> Option<u32> {
    let hwnd = hwnd as HWND;
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for row in rows {
            match row {
                MenuRow::Separator => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
                MenuRow::Header(title) => {
                    let title = wide(title);
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, title.as_ptr());
                }
                MenuRow::Item {
                    id,
                    title,
                    checked,
                    key,
                } => {
                    // Win32 right-aligns whatever follows a tab.
                    let label = match key {
                        Some(key) if key.command => {
                            format!("{title}\tCtrl+{}", key.key.to_uppercase())
                        }
                        Some(key) => format!("{title}\t{}", key.key.to_uppercase()),
                        None => title.clone(),
                    };
                    let label = wide(&label);
                    let flags = if *checked {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    AppendMenuW(menu, flags, *id as usize, label.as_ptr());
                }
            }
        }
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        // Without the window in front the menu does not close when the user
        // clicks elsewhere.
        SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        (picked > 0).then_some(picked as u32)
    }
}

/// The pointer in gpui's logical global space, for a window on a display
/// with `scale` physical pixels per point.
pub fn pointer(scale: f32) -> Option<(f32, f32)> {
    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    let scale = if scale > 0. { scale } else { 1. };
    Some((point.x as f32 / scale, point.y as f32 / scale))
}
