//! The URL scheme API prompt on Windows. `rfd` builds a plain `MessageBoxW`
//! here (no common controls v6), which shows OK and Cancel, makes OK the
//! default and opens beneath Cap's topmost main window. This one keeps the
//! message box but labels its buttons, makes "Don't Allow" the default, and
//! brings it above Cap's windows into the foreground.

use std::cell::{Cell, RefCell};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, GetTextExtentPoint32W, HGDIOBJ, MapWindowPoints, ReleaseDC, SelectObject,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetClassNameW, GetDlgItem, GetWindowRect, HCBT_ACTIVATE, HHOOK, HWND_TOPMOST,
    IDCANCEL, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND, MB_TOPMOST,
    MessageBoxW, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetWindowPos, SetWindowTextW, SetWindowsHookExW, UnhookWindowsHookEx, WH_CBT, WM_GETFONT,
};

struct Labels {
    allow: Vec<u16>,
    deny: Vec<u16>,
}

thread_local! {
    static LABELS: RefCell<Option<Labels>> = const { RefCell::new(None) };
    static HOOK: Cell<HHOOK> = const { Cell::new(null_mut()) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A button label shows `&` only when doubled; a single one marks a mnemonic.
pub(super) fn button_label(text: &str) -> String {
    text.replace('&', "&&")
}

/// Only "Launch & Allow" returns true; "Don't Allow" (the default button),
/// Escape and closing the box all deny.
pub fn url_scheme_prompt(title: &str, message: &str, allow: &str, deny: &str) -> bool {
    LABELS.with(|slot| {
        *slot.borrow_mut() = Some(Labels {
            allow: wide(&button_label(allow)),
            deny: wide(&button_label(deny)),
        })
    });
    let hook = unsafe { SetWindowsHookExW(WH_CBT, Some(on_cbt), null_mut(), GetCurrentThreadId()) };
    if hook.is_null() {
        tracing::warn!("URL scheme prompt: no CBT hook, the buttons keep their stock labels");
    }
    HOOK.with(|slot| slot.set(hook));
    let text = wide(message);
    let caption = wide(title);
    let answer = unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    unhook();
    LABELS.with(|slot| slot.borrow_mut().take());
    answer == IDOK
}

fn unhook() {
    let hook = HOOK.with(|slot| slot.replace(null_mut()));
    if !hook.is_null() {
        unsafe { UnhookWindowsHookEx(hook) };
    }
}

fn is_dialog(window: HWND) -> bool {
    let mut class = [0u16; 16];
    let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
    length > 0 && String::from_utf16_lossy(&class[..length as usize]) == "#32770"
}

/// The message box's own activation: label its buttons, then put it above
/// Cap's topmost windows and into the foreground (Cap.exe forwarding the URL
/// allowed this process to take it).
unsafe extern "system" fn on_cbt(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HCBT_ACTIVATE as i32 && is_dialog(wparam as HWND) {
        let dialog = wparam as HWND;
        if let Some(labels) = LABELS.with(|slot| slot.borrow_mut().take()) {
            unsafe { label_buttons(dialog, &labels) };
        }
        unsafe {
            SetWindowPos(dialog, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            SetForegroundWindow(dialog);
        }
        unhook();
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Labels the two buttons and widens both alike when a label needs it,
/// keeping them right-aligned with their gap.
unsafe fn label_buttons(dialog: HWND, labels: &Labels) {
    let ok = unsafe { GetDlgItem(dialog, IDOK) };
    let cancel = unsafe { GetDlgItem(dialog, IDCANCEL) };
    if ok.is_null() || cancel.is_null() {
        return;
    }
    unsafe {
        SetWindowTextW(ok, labels.allow.as_ptr());
        SetWindowTextW(cancel, labels.deny.as_ptr());
    }
    let (Some(ok_rect), Some(cancel_rect)) = (unsafe { client_rect(ok, dialog) }, unsafe {
        client_rect(cancel, dialog)
    }) else {
        return;
    };
    let height = cancel_rect.bottom - cancel_rect.top;
    let needed = unsafe { text_width(ok, &labels.allow) }
        .max(unsafe { text_width(cancel, &labels.deny) })
        + height;
    let width = cancel_rect.right - cancel_rect.left;
    if needed <= width {
        return;
    }
    let gap = cancel_rect.left - ok_rect.right;
    let cancel_left = cancel_rect.right - needed;
    let ok_left = (cancel_left - gap - needed).max(height / 2);
    unsafe {
        SetWindowPos(
            cancel,
            null_mut(),
            cancel_left,
            cancel_rect.top,
            needed,
            height,
            SWP_NOZORDER,
        );
        SetWindowPos(
            ok,
            null_mut(),
            ok_left,
            ok_rect.top,
            needed,
            height,
            SWP_NOZORDER,
        );
    }
}

unsafe fn client_rect(control: HWND, dialog: HWND) -> Option<RECT> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(control, &mut rect) } == 0 {
        return None;
    }
    let mut points = [
        POINT {
            x: rect.left,
            y: rect.top,
        },
        POINT {
            x: rect.right,
            y: rect.bottom,
        },
    ];
    unsafe { MapWindowPoints(null_mut(), dialog, points.as_mut_ptr(), 2) };
    Some(RECT {
        left: points[0].x,
        top: points[0].y,
        right: points[1].x,
        bottom: points[1].y,
    })
}

/// The label's width in the button's own font, mnemonic markers excluded.
unsafe fn text_width(button: HWND, label: &[u16]) -> i32 {
    let shown =
        String::from_utf16_lossy(label.strip_suffix(&[0]).unwrap_or(label)).replace("&&", "&");
    let text: Vec<u16> = shown.encode_utf16().collect();
    let dc = unsafe { GetDC(button) };
    if dc.is_null() {
        return 0;
    }
    let font = unsafe { SendMessageW(button, WM_GETFONT, 0, 0) } as HGDIOBJ;
    let previous = (!font.is_null()).then(|| unsafe { SelectObject(dc, font) });
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe { GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size) };
    if let Some(previous) = previous {
        unsafe { SelectObject(dc, previous) };
    }
    unsafe { ReleaseDC(button, dc) };
    size.cx
}

#[cfg(test)]
mod tests {
    #[test]
    fn ampersands_show_as_text_not_mnemonics() {
        assert_eq!(super::button_label("Launch & Allow"), "Launch && Allow");
        assert_eq!(super::button_label("Don't Allow"), "Don't Allow");
    }
}
