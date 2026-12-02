//! Win32 pieces of a pin: its right-click menu.

use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_SEPARATOR,
        MF_STRING, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenu,
    },
};

use super::MenuRow;

/// Show `rows` at the pointer and return the picked row's id. Blocks while
/// the menu is open, so the caller holds no gpui borrow.
pub fn show_menu(hwnd: isize, rows: &[Option<MenuRow>]) -> Option<u32> {
    let hwnd = hwnd as HWND;
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for row in rows {
            match row {
                None => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
                Some(row) => {
                    let title: Vec<u16> = row.title.encode_utf16().chain(Some(0)).collect();
                    let flags = if row.checked {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    AppendMenuW(menu, flags, row.id as usize, title.as_ptr());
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
