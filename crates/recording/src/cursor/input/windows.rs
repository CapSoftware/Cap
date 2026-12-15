use super::{MouseCoalesce, Notice};
use device_query::Keycode;
use std::{
    cell::RefCell,
    sync::Arc,
    thread::{self, JoinHandle},
    time::Instant,
};
use windows::Win32::{
    Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{MAPVK_VSC_TO_VK_EX, MapVirtualKeyW},
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE,
            PeekMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
            UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
            WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};
use windows::core::PCWSTR;

struct HookContext {
    tx: flume::Sender<Notice>,
    coalesce: Arc<MouseCoalesce>,
}

thread_local! {
    static HOOK_CONTEXT: RefCell<Option<HookContext>> = const { RefCell::new(None) };
}

fn clear_context() {
    HOOK_CONTEXT.with(|cell| {
        cell.borrow_mut().take();
    });
}

fn resolve_virtual_key(vk: u32, scan_code: u32) -> u32 {
    match vk {
        0x10..=0x12 => {
            let mapped = unsafe { MapVirtualKeyW(scan_code, MAPVK_VSC_TO_VK_EX) };
            match (vk, mapped) {
                (0x10, 0xA0 | 0xA1) => mapped,
                (0x11, 0xA2 | 0xA3) => mapped,
                (0x12, 0xA4 | 0xA5) => mapped,
                (0x10, _) if scan_code == 0x36 => 0xA1,
                (0x10, _) => 0xA0,
                (0x11, _) if scan_code == 0x1D => 0xA3,
                (0x11, _) => 0xA2,
                (0x12, _) if scan_code == 0x38 => 0xA5,
                (0x12, _) => 0xA4,
                _ => vk,
            }
        }
        _ => vk,
    }
}

fn map_vk(vk: u32) -> Option<Keycode> {
    use Keycode::*;
    const LETTERS: [Keycode; 26] = [
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    ];
    const DIGITS: [Keycode; 10] = [Key0, Key1, Key2, Key3, Key4, Key5, Key6, Key7, Key8, Key9];
    const NUMPAD: [Keycode; 10] = [
        Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9,
    ];
    const FUNCTION_KEYS: [Keycode; 20] = [
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20,
    ];
    if (0x41..=0x5A).contains(&vk) {
        return Some(LETTERS[(vk - 0x41) as usize]);
    }
    if (0x30..=0x39).contains(&vk) {
        return Some(DIGITS[(vk - 0x30) as usize]);
    }
    if (0x60..=0x69).contains(&vk) {
        return Some(NUMPAD[(vk - 0x60) as usize]);
    }
    if (0x70..=0x83).contains(&vk) {
        return Some(FUNCTION_KEYS[(vk - 0x70) as usize]);
    }
    Some(match vk {
        0x6B => NumpadAdd,
        0x6D => NumpadSubtract,
        0x6F => NumpadDivide,
        0x6A => NumpadMultiply,
        0x92 => NumpadEquals,
        0x6E => NumpadDecimal,
        0x20 => Space,
        0xA2 => LControl,
        0xA3 => RControl,
        0xA0 => LShift,
        0xA1 => RShift,
        0xA4 => LAlt,
        0xA5 => RAlt,
        0x5B => LMeta,
        0x5C => RMeta,
        0x0D => Enter,
        0x1B => Escape,
        0x26 => Up,
        0x28 => Down,
        0x25 => Left,
        0x27 => Right,
        0x08 => Backspace,
        0x14 => CapsLock,
        0x09 => Tab,
        0x24 => Home,
        0x23 => End,
        0x21 => PageUp,
        0x22 => PageDown,
        0x2D => Insert,
        0x2E => Delete,
        0xC0 => Grave,
        0xBD => Minus,
        0xBB => Equal,
        0xDB => LeftBracket,
        0xDD => RightBracket,
        0xDC => BackSlash,
        0xBA => Semicolon,
        0xDE => Apostrophe,
        0xBC => Comma,
        0xBE => Dot,
        0xBF => Slash,
        _ => return None,
    })
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let message = wparam.0 as u32;
        let down = match message {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let Some(down) = down {
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let vk = resolve_virtual_key(info.vkCode, info.scanCode);
            if let Some(key) = map_vk(vk) {
                let at = Instant::now();
                let _ = HOOK_CONTEXT.try_with(|cell| {
                    if let Ok(borrow) = cell.try_borrow()
                        && let Some(context) = borrow.as_ref()
                    {
                        let _ = context.tx.send(Notice::Key { key, down, at });
                    }
                });
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let _ = HOOK_CONTEXT.try_with(|cell| {
            if let Ok(borrow) = cell.try_borrow()
                && let Some(context) = borrow.as_ref()
            {
                context.coalesce.notice(&context.tx);
            }
        });
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub(super) struct WindowsBackend {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl WindowsBackend {
    pub(super) fn seed(&mut self, _held: &[Keycode]) {}
}

impl Drop for WindowsBackend {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    keyboard_capture: bool,
    coalesce: Arc<MouseCoalesce>,
    tx: flume::Sender<Notice>,
    ready: std::sync::mpsc::Sender<Option<u32>>,
) {
    let mut msg = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    HOOK_CONTEXT.with(|cell| {
        *cell.borrow_mut() = Some(HookContext { tx, coalesce });
    });
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .ok()
        .map(HINSTANCE::from);
    let keyboard = if keyboard_capture {
        match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) } {
            Ok(hook) => Some(hook),
            Err(_) => {
                clear_context();
                let _ = ready.send(None);
                return;
            }
        }
    } else {
        None
    };
    let mouse = match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) } {
        Ok(hook) => hook,
        Err(_) => {
            if let Some(keyboard) = keyboard {
                let _ = unsafe { UnhookWindowsHookEx(keyboard) };
            }
            clear_context();
            let _ = ready.send(None);
            return;
        }
    };
    let thread_id = unsafe { GetCurrentThreadId() };
    if ready.send(Some(thread_id)).is_err() {
        let _ = unsafe { UnhookWindowsHookEx(mouse) };
        if let Some(keyboard) = keyboard {
            let _ = unsafe { UnhookWindowsHookEx(keyboard) };
        }
        clear_context();
        return;
    }
    loop {
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        let _ = unsafe { TranslateMessage(&msg) };
        let _ = unsafe { DispatchMessageW(&msg) };
    }
    let _ = unsafe { UnhookWindowsHookEx(mouse) };
    if let Some(keyboard) = keyboard {
        let _ = unsafe { UnhookWindowsHookEx(keyboard) };
    }
    clear_context();
}

pub(super) fn start(
    keyboard_capture: bool,
    coalesce: Arc<MouseCoalesce>,
) -> Option<(flume::Receiver<Notice>, WindowsBackend)> {
    let (tx, rx) = flume::unbounded::<Notice>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = thread::Builder::new()
        .name("cursor-input-hook".to_string())
        .spawn(move || run(keyboard_capture, coalesce, tx, ready_tx))
        .ok()?;
    match ready_rx.recv() {
        Ok(Some(thread_id)) => Some((
            rx,
            WindowsBackend {
                thread_id,
                thread: Some(thread),
            },
        )),
        _ => {
            let _ = thread.join();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_key_mapping_matches_device_query_set() {
        assert_eq!(map_vk(0x41), Some(Keycode::A));
        assert_eq!(map_vk(0x30), Some(Keycode::Key0));
        assert_eq!(map_vk(0x60), Some(Keycode::Numpad0));
        assert_eq!(map_vk(0x70), Some(Keycode::F1));
        assert_eq!(map_vk(0x83), Some(Keycode::F20));
        assert_eq!(map_vk(0xA0), Some(Keycode::LShift));
        assert_eq!(map_vk(0x5B), Some(Keycode::LMeta));
        assert_eq!(map_vk(0x07), None);
    }
}
