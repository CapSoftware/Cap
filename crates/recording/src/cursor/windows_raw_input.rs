//! Event-driven Win32 Raw Input backend for cursor and keyboard recording.
//! Falls back to `device_query` if registration fails or is already owned.

use device_query::{DeviceQuery, DeviceState, Keycode, MouseState};
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT, WAIT_OBJECT_0};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, VIRTUAL_KEY, VK_ADD, VK_BACK, VK_CAPITAL, VK_CONTROL,
    VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LCONTROL,
    VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_MULTIPLY, VK_NEXT, VK_NUMPAD0, VK_NUMPAD1,
    VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8, VK_NUMPAD9,
    VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA,
    VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, HWND_MESSAGE, MSG,
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_INPUT,
    RI_KEY_BREAK, RI_KEY_E0, RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP, RI_MOUSE_BUTTON_5_DOWN,
    RI_MOUSE_BUTTON_5_UP, RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP,
    RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP, RI_MOUSE_RIGHT_BUTTON_DOWN,
    RI_MOUSE_RIGHT_BUTTON_UP, WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT,
};
use windows::core::w;

/// `RegisterRawInputDevices` is process-wide per `(usUsagePage, usUsage)` pair,
/// so only one backend owns registration at a time.
static RAW_INPUT_OWNER: AtomicIsize = AtomicIsize::new(0);

// Indices 1..=5 match `device_query::MouseState::button_pressed` (1-based).
const MOUSE_BUTTON_FLAGS: [(u32, u32, usize); 5] = [
    (RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP, 1),
    (RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP, 2),
    (RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP, 3),
    (RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP, 4),
    (RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP, 5),
];

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
struct ResolvedKey {
    vk: u16,
    extended: bool,
}

pub(super) struct WinStopEvent(HANDLE);

// SAFETY: Win32 event HANDLEs are thread-safe kernel objects supporting
// concurrent `SetEvent` and wait operations across threads.
unsafe impl Send for WinStopEvent {}
unsafe impl Sync for WinStopEvent {}

impl WinStopEvent {
    pub(super) fn new() -> Option<Self> {
        unsafe { CreateEventW(None, true, false, None) }
            .ok()
            .map(Self)
    }

    pub(super) fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for WinStopEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct RawInputTracker {
    keyboard_capture: bool,
    buttons: [bool; 6],
    pending_button_up: [bool; 6],
    last_coords: (i32, i32),
    held_keys: HashSet<ResolvedKey>,
}

fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok().map(|()| (pt.x, pt.y))
}

impl RawInputTracker {
    fn new(keyboard_capture: bool) -> Self {
        Self {
            keyboard_capture,
            buttons: [false; 6],
            pending_button_up: [false; 6],
            last_coords: cursor_pos().unwrap_or((0, 0)),
            held_keys: HashSet::new(),
        }
    }

    fn drain_pending_button_up(&mut self) -> bool {
        let mut any = false;
        for idx in 1..self.pending_button_up.len() {
            if self.pending_button_up[idx] {
                self.pending_button_up[idx] = false;
                self.buttons[idx] = false;
                any = true;
            }
        }
        any
    }

    fn handle_wm_input(&mut self, lparam: isize) -> bool {
        let mut raw = RAWINPUT::default();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let copied = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam as *mut std::ffi::c_void),
                RID_INPUT,
                Some((&mut raw as *mut RAWINPUT).cast()),
                &mut size,
                header_size,
            )
        };
        if copied == u32::MAX {
            return false;
        }

        if raw.header.dwType == RIM_TYPEMOUSE.0 {
            let flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags } as u32;
            let mut changed = false;
            for (down, up, idx) in MOUSE_BUTTON_FLAGS {
                match (flags & down != 0, flags & up != 0, self.buttons[idx]) {
                    (true, true, false) => {
                        self.buttons[idx] = true;
                        self.pending_button_up[idx] = true;
                        changed = true;
                    }
                    (true, true, true) | (false, true, true) => {
                        self.buttons[idx] = false;
                        self.pending_button_up[idx] = false;
                        changed = true;
                    }
                    (true, false, false) => {
                        self.buttons[idx] = true;
                        self.pending_button_up[idx] = false;
                        changed = true;
                    }
                    _ => {}
                }
            }
            return changed;
        }

        if self.keyboard_capture && raw.header.dwType == RIM_TYPEKEYBOARD.0 {
            let kb = unsafe { raw.data.keyboard };
            let key = resolve_key(kb.VKey, kb.MakeCode, kb.Flags);
            if resolved_key_to_keycode(key).is_none() {
                return false;
            }
            let released = (kb.Flags as u32 & RI_KEY_BREAK) != 0;
            return if released {
                self.held_keys.remove(&key)
            } else {
                self.held_keys.insert(key)
            };
        }

        false
    }

    fn read_mouse(&mut self) -> MouseState {
        if let Some(coords) = cursor_pos() {
            self.last_coords = coords;
        }
        MouseState {
            coords: self.last_coords,
            button_pressed: self.buttons.to_vec(),
        }
    }

    fn held_keys(&self) -> Vec<Keycode> {
        if !self.keyboard_capture {
            return Vec::new();
        }
        let mut keys = Vec::with_capacity(self.held_keys.len());
        for &key in &self.held_keys {
            if let Some(keycode) = resolved_key_to_keycode(key)
                && !keys.contains(&keycode)
            {
                keys.push(keycode);
            }
        }
        keys
    }
}

struct RawInputState {
    hwnd: HWND,
    tracker: RawInputTracker,
}

impl Drop for RawInputState {
    fn drop(&mut self) {
        let raw_hwnd = self.hwnd.0 as isize;
        if RAW_INPUT_OWNER.load(Ordering::Acquire) == raw_hwnd {
            let (devices, len) = raw_input_devices(
                self.tracker.keyboard_capture,
                RIDEV_REMOVE,
                HWND::default(),
            );
            unsafe {
                let _ = RegisterRawInputDevices(
                    &devices[..len],
                    std::mem::size_of::<RAWINPUTDEVICE>() as u32,
                );
            }
            release_owner(&RAW_INPUT_OWNER, raw_hwnd);
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

enum InputMode {
    RawInput(RawInputState),
    Fallback {
        device_state: DeviceState,
        keyboard_capture: bool,
    },
}

pub(super) struct WindowsInputBackend {
    mode: InputMode,
}

impl WindowsInputBackend {
    pub(super) fn new(keyboard_capture: bool) -> Self {
        let mode = match register_raw_input_window(keyboard_capture) {
            Some(hwnd) => InputMode::RawInput(RawInputState {
                hwnd,
                tracker: RawInputTracker::new(keyboard_capture),
            }),
            None => {
                tracing::warn!("Win32 Raw Input unavailable; falling back to device_query");
                InputMode::Fallback {
                    device_state: DeviceState::new(),
                    keyboard_capture,
                }
            }
        };
        Self { mode }
    }

    pub(super) fn is_raw_input(&self) -> bool {
        matches!(self.mode, InputMode::RawInput(_))
    }

    pub(super) fn wait_and_drain(
        &mut self,
        stop_event: Option<&WinStopEvent>,
        timeout_ms: u32,
    ) -> ControlFlow<()> {
        let handles = stop_event.map(|e| [e.raw()]);
        let has_pending_up = match &self.mode {
            InputMode::RawInput(state) => state.tracker.pending_button_up.iter().any(|&p| p),
            InputMode::Fallback { .. } => false,
        };
        let wait_timeout = if has_pending_up { 0 } else { timeout_ms };
        let res = unsafe {
            MsgWaitForMultipleObjectsEx(
                handles.as_ref().map(|h| h.as_slice()),
                wait_timeout,
                QS_INPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if handles.is_some() && res == WAIT_OBJECT_0 {
            return ControlFlow::Break(());
        }

        let InputMode::RawInput(state) = &mut self.mode else {
            return ControlFlow::Continue(());
        };
        if state.tracker.drain_pending_button_up() {
            return ControlFlow::Continue(());
        }

        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, Some(state.hwnd), 0, 0, PM_REMOVE) }.as_bool() {
            let changed = if msg.message == WM_INPUT {
                state.tracker.handle_wm_input(msg.lParam.0)
            } else {
                false
            };
            unsafe {
                let _ = DefWindowProcW(state.hwnd, msg.message, msg.wParam, msg.lParam);
            }
            // Yield after a button/key transition so a following up/down event
            // in the queue is sampled on the next tick instead of coalescing.
            if changed {
                break;
            }
        }
        ControlFlow::Continue(())
    }

    pub(super) fn read_mouse(&mut self) -> MouseState {
        match &mut self.mode {
            InputMode::RawInput(state) => state.tracker.read_mouse(),
            InputMode::Fallback { device_state, .. } => device_state.get_mouse(),
        }
    }

    pub(super) fn held_keys(&self) -> Vec<Keycode> {
        match &self.mode {
            InputMode::RawInput(state) => state.tracker.held_keys(),
            InputMode::Fallback {
                device_state,
                keyboard_capture,
            } => {
                if *keyboard_capture {
                    device_state.get_keys()
                } else {
                    Vec::new()
                }
            }
        }
    }
}

fn claim_owner(slot: &AtomicIsize, raw_hwnd: isize) -> bool {
    slot.compare_exchange(0, raw_hwnd, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn release_owner(slot: &AtomicIsize, raw_hwnd: isize) -> bool {
    slot.compare_exchange(raw_hwnd, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn raw_input_devices(
    keyboard_capture: bool,
    flags: RAWINPUTDEVICE_FLAGS,
    hwnd_target: HWND,
) -> ([RAWINPUTDEVICE; 2], usize) {
    let mouse = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x02,
        dwFlags: flags,
        hwndTarget: hwnd_target,
    };
    let keyboard = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: flags,
        hwndTarget: hwnd_target,
    };
    let len = if keyboard_capture { 2 } else { 1 };
    ([mouse, keyboard], len)
}

fn register_raw_input_window(keyboard_capture: bool) -> Option<HWND> {
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("CapRawInput"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
    }
    .ok()?;

    let raw_hwnd = hwnd.0 as isize;
    if !claim_owner(&RAW_INPUT_OWNER, raw_hwnd) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return None;
    }

    let (devices, len) = raw_input_devices(keyboard_capture, RIDEV_INPUTSINK, hwnd);
    if unsafe {
        RegisterRawInputDevices(
            &devices[..len],
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        )
    }
    .is_err()
    {
        release_owner(&RAW_INPUT_OWNER, raw_hwnd);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return None;
    }

    Some(hwnd)
}

const DIGITS: [Keycode; 10] = [
    Keycode::Key0,
    Keycode::Key1,
    Keycode::Key2,
    Keycode::Key3,
    Keycode::Key4,
    Keycode::Key5,
    Keycode::Key6,
    Keycode::Key7,
    Keycode::Key8,
    Keycode::Key9,
];

const LETTERS: [Keycode; 26] = [
    Keycode::A,
    Keycode::B,
    Keycode::C,
    Keycode::D,
    Keycode::E,
    Keycode::F,
    Keycode::G,
    Keycode::H,
    Keycode::I,
    Keycode::J,
    Keycode::K,
    Keycode::L,
    Keycode::M,
    Keycode::N,
    Keycode::O,
    Keycode::P,
    Keycode::Q,
    Keycode::R,
    Keycode::S,
    Keycode::T,
    Keycode::U,
    Keycode::V,
    Keycode::W,
    Keycode::X,
    Keycode::Y,
    Keycode::Z,
];

const FKEYS: [Keycode; 20] = [
    Keycode::F1,
    Keycode::F2,
    Keycode::F3,
    Keycode::F4,
    Keycode::F5,
    Keycode::F6,
    Keycode::F7,
    Keycode::F8,
    Keycode::F9,
    Keycode::F10,
    Keycode::F11,
    Keycode::F12,
    Keycode::F13,
    Keycode::F14,
    Keycode::F15,
    Keycode::F16,
    Keycode::F17,
    Keycode::F18,
    Keycode::F19,
    Keycode::F20,
];

fn resolve_key(vkey: u16, make_code: u16, flags: u16) -> ResolvedKey {
    let extended = (flags as u32 & RI_KEY_E0) != 0;
    let vk = match VIRTUAL_KEY(vkey) {
        VK_SHIFT => match make_code {
            0 => VK_LSHIFT.0,
            sc => match unsafe { MapVirtualKeyW(sc as u32, MAPVK_VSC_TO_VK_EX) } as u16 {
                0 => VK_LSHIFT.0,
                mapped => mapped,
            },
        },
        VK_CONTROL => {
            if extended {
                VK_RCONTROL.0
            } else {
                VK_LCONTROL.0
            }
        }
        VK_MENU => {
            if extended {
                VK_RMENU.0
            } else {
                VK_LMENU.0
            }
        }
        other => other.0,
    };
    ResolvedKey { vk, extended }
}

fn resolved_key_to_keycode(key: ResolvedKey) -> Option<Keycode> {
    Some(match VIRTUAL_KEY(key.vk) {
        VIRTUAL_KEY(vk @ 0x30..=0x39) => DIGITS[(vk - 0x30) as usize],
        VIRTUAL_KEY(vk @ 0x41..=0x5A) => LETTERS[(vk - 0x41) as usize],
        VIRTUAL_KEY(vk @ 0x70..=0x83) => FKEYS[(vk - 0x70) as usize],
        VK_ESCAPE => Keycode::Escape,
        VK_SPACE => Keycode::Space,
        VK_LCONTROL => Keycode::LControl,
        VK_RCONTROL => Keycode::RControl,
        VK_LSHIFT => Keycode::LShift,
        VK_RSHIFT => Keycode::RShift,
        VK_LMENU => Keycode::LAlt,
        VK_RMENU => Keycode::RAlt,
        VK_LWIN => Keycode::LMeta,
        VK_RWIN => Keycode::RMeta,
        VK_RETURN if key.extended => Keycode::NumpadEnter,
        VK_RETURN => Keycode::Enter,
        VK_UP => Keycode::Up,
        VK_DOWN => Keycode::Down,
        VK_LEFT => Keycode::Left,
        VK_RIGHT => Keycode::Right,
        VK_BACK => Keycode::Backspace,
        VK_CAPITAL => Keycode::CapsLock,
        VK_TAB => Keycode::Tab,
        VK_HOME => Keycode::Home,
        VK_END => Keycode::End,
        VK_PRIOR => Keycode::PageUp,
        VK_NEXT => Keycode::PageDown,
        VK_INSERT => Keycode::Insert,
        VK_DELETE => Keycode::Delete,
        VK_NUMPAD0 => Keycode::Numpad0,
        VK_NUMPAD1 => Keycode::Numpad1,
        VK_NUMPAD2 => Keycode::Numpad2,
        VK_NUMPAD3 => Keycode::Numpad3,
        VK_NUMPAD4 => Keycode::Numpad4,
        VK_NUMPAD5 => Keycode::Numpad5,
        VK_NUMPAD6 => Keycode::Numpad6,
        VK_NUMPAD7 => Keycode::Numpad7,
        VK_NUMPAD8 => Keycode::Numpad8,
        VK_NUMPAD9 => Keycode::Numpad9,
        VK_SUBTRACT => Keycode::NumpadSubtract,
        VK_ADD => Keycode::NumpadAdd,
        VK_DIVIDE => Keycode::NumpadDivide,
        VK_MULTIPLY => Keycode::NumpadMultiply,
        VK_DECIMAL => Keycode::NumpadDecimal,
        VK_OEM_3 => Keycode::Grave,
        VK_OEM_MINUS => Keycode::Minus,
        VK_OEM_PLUS => Keycode::Equal,
        VK_OEM_4 => Keycode::LeftBracket,
        VK_OEM_6 => Keycode::RightBracket,
        VK_OEM_5 => Keycode::BackSlash,
        VK_OEM_1 => Keycode::Semicolon,
        VK_OEM_7 => Keycode::Apostrophe,
        VK_OEM_COMMA => Keycode::Comma,
        VK_OEM_PERIOD => Keycode::Dot,
        VK_OEM_2 => Keycode::Slash,
        _ => return None,
    })
}

#[cfg(test)]
pub(super) fn vkey_to_keycode(vkey: u16, make_code: u16, flags: u16) -> Option<Keycode> {
    resolved_key_to_keycode(resolve_key(vkey, make_code, flags))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vkey_maps_letters_digits_modifiers_and_navigation() {
        assert_eq!(vkey_to_keycode(0x41, 0x1E, 0), Some(Keycode::A));
        assert_eq!(vkey_to_keycode(0x30, 0x0B, 0), Some(Keycode::Key0));
        assert_eq!(vkey_to_keycode(0x70, 0x3B, 0), Some(Keycode::F1));
        assert_eq!(vkey_to_keycode(0x83, 0, 0), Some(Keycode::F20));
        assert_eq!(
            vkey_to_keycode(VK_CONTROL.0, 0x1D, 0),
            Some(Keycode::LControl)
        );
        assert_eq!(
            vkey_to_keycode(VK_CONTROL.0, 0x1D, RI_KEY_E0 as u16),
            Some(Keycode::RControl)
        );
        assert_eq!(vkey_to_keycode(VK_MENU.0, 0x38, 0), Some(Keycode::LAlt));
        assert_eq!(
            vkey_to_keycode(VK_MENU.0, 0x38, RI_KEY_E0 as u16),
            Some(Keycode::RAlt)
        );
        assert_eq!(vkey_to_keycode(VK_SHIFT.0, 0x2A, 0), Some(Keycode::LShift));
        assert_eq!(vkey_to_keycode(VK_SHIFT.0, 0x36, 0), Some(Keycode::RShift));
        assert_eq!(vkey_to_keycode(VK_LWIN.0, 0, 0), Some(Keycode::LMeta));
        assert_eq!(vkey_to_keycode(VK_RWIN.0, 0, 0), Some(Keycode::RMeta));
        assert_eq!(vkey_to_keycode(VK_OEM_PERIOD.0, 0, 0), Some(Keycode::Dot));
        assert_eq!(
            vkey_to_keycode(VK_DECIMAL.0, 0, 0),
            Some(Keycode::NumpadDecimal)
        );
        assert_eq!(vkey_to_keycode(VK_RETURN.0, 0, 0), Some(Keycode::Enter));
        assert_eq!(
            vkey_to_keycode(VK_RETURN.0, 0, RI_KEY_E0 as u16),
            Some(Keycode::NumpadEnter)
        );
        assert_eq!(
            vkey_to_keycode(VK_UP.0, 0, RI_KEY_E0 as u16),
            Some(Keycode::Up)
        );
        assert_eq!(vkey_to_keycode(VK_OEM_2.0, 0, 0), Some(Keycode::Slash));
        assert_eq!(vkey_to_keycode(0xFF, 0, 0), None);
    }

    #[test]
    fn dual_held_keys_with_different_e0_do_not_collide() {
        let mut tracker = RawInputTracker::new(true);
        let arrow_up = ResolvedKey {
            vk: VK_UP.0,
            extended: true,
        };
        let numpad_up = ResolvedKey {
            vk: VK_UP.0,
            extended: false,
        };
        tracker.held_keys.insert(arrow_up);
        tracker.held_keys.insert(numpad_up);
        assert_eq!(tracker.held_keys(), vec![Keycode::Up]);
        tracker.held_keys.remove(&arrow_up);
        assert_eq!(tracker.held_keys(), vec![Keycode::Up]);
        tracker.held_keys.remove(&numpad_up);
        assert!(tracker.held_keys().is_empty());
    }

    #[test]
    fn overlapping_backends_do_not_clobber_raw_input_owner() {
        let slot = AtomicIsize::new(0);
        assert!(claim_owner(&slot, 101));
        assert!(!claim_owner(&slot, 202));
        assert!(!release_owner(&slot, 202));
        assert_eq!(slot.load(Ordering::Acquire), 101);
        assert!(release_owner(&slot, 101));
        assert_eq!(slot.load(Ordering::Acquire), 0);

        let first = WindowsInputBackend::new(false);
        let owner_after_first = RAW_INPUT_OWNER.load(Ordering::Acquire);
        let second = WindowsInputBackend::new(false);
        assert!(!second.is_raw_input());
        drop(second);
        if first.is_raw_input() {
            assert_eq!(RAW_INPUT_OWNER.load(Ordering::Acquire), owner_after_first);
        }
        drop(first);
    }
}
