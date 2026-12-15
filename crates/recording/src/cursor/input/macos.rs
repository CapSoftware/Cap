use super::{MouseCoalesce, Notice};
use device_query::Keycode;
use std::{
    ffi::c_void,
    ptr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type CFMachPortRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CGEventRef = *mut c_void;
type CGEventTapProxy = *mut c_void;
type TapCallback =
    unsafe extern "C" fn(CGEventTapProxy, u32, CGEventRef, *mut c_void) -> CGEventRef;

const SESSION_TAP: u32 = 1;
const HEAD_INSERT: u32 = 0;
const LISTEN_ONLY: u32 = 1;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const LEFT_MOUSE_DOWN: u32 = 1;
const LEFT_MOUSE_UP: u32 = 2;
const RIGHT_MOUSE_DOWN: u32 = 3;
const RIGHT_MOUSE_UP: u32 = 4;
const MOUSE_MOVED: u32 = 5;
const LEFT_MOUSE_DRAGGED: u32 = 6;
const RIGHT_MOUSE_DRAGGED: u32 = 7;
const SCROLL_WHEEL: u32 = 22;
const TABLET_POINTER: u32 = 23;
const TABLET_PROXIMITY: u32 = 24;
const OTHER_MOUSE_DOWN: u32 = 25;
const OTHER_MOUSE_UP: u32 = 26;
const OTHER_MOUSE_DRAGGED: u32 = 27;

const KEYBOARD_AUTOREPEAT_FIELD: u32 = 8;
const KEYBOARD_KEYCODE_FIELD: u32 = 9;
const COMBINED_STATE: i32 = 0;
const CAPS_LOCK_KEYCODE: u16 = 0x39;

const SHIFT_FLAG: u64 = 1 << 17;
const CONTROL_FLAG: u64 = 1 << 18;
const OPTION_FLAG: u64 = 1 << 19;
const COMMAND_FLAG: u64 = 1 << 20;
const LEFT_SHIFT_DEVICE: u64 = 1 << 1;
const RIGHT_SHIFT_DEVICE: u64 = 1 << 2;
const LEFT_CONTROL_DEVICE: u64 = 1 << 0;
const RIGHT_CONTROL_DEVICE: u64 = 1 << 13;
const LEFT_OPTION_DEVICE: u64 = 1 << 5;
const RIGHT_OPTION_DEVICE: u64 = 1 << 6;
const LEFT_COMMAND_DEVICE: u64 = 1 << 3;
const RIGHT_COMMAND_DEVICE: u64 = 1 << 4;

const KEY_EVENT_MASK: u64 = (1 << KEY_DOWN) | (1 << KEY_UP) | (1 << FLAGS_CHANGED);
const MOUSE_EVENT_MASK: u64 = (1 << LEFT_MOUSE_DOWN)
    | (1 << LEFT_MOUSE_UP)
    | (1 << RIGHT_MOUSE_DOWN)
    | (1 << RIGHT_MOUSE_UP)
    | (1 << MOUSE_MOVED)
    | (1 << LEFT_MOUSE_DRAGGED)
    | (1 << RIGHT_MOUSE_DRAGGED)
    | (1 << SCROLL_WHEEL)
    | (1 << TABLET_POINTER)
    | (1 << TABLET_PROXIMITY)
    | (1 << OTHER_MOUSE_DOWN)
    | (1 << OTHER_MOUSE_UP)
    | (1 << OTHER_MOUSE_DRAGGED);

const MODIFIER_KEYS: [Keycode; 8] = [
    Keycode::LShift,
    Keycode::RShift,
    Keycode::LControl,
    Keycode::RControl,
    Keycode::LOption,
    Keycode::ROption,
    Keycode::Command,
    Keycode::RCommand,
];

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: TapCallback,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: u8);
    fn CGEventTapIsEnabled(tap: CFMachPortRef) -> u8;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetTimestamp(event: CGEventRef) -> u64;
    fn CGEventSourceKeyState(state_id: i32, keycode: u16) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: CFMachPortRef,
        order: isize,
    ) -> CFRunLoopSourceRef;
    fn CFMachPortInvalidate(port: CFMachPortRef);
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(run_loop: CFRunLoopRef, source: CFRunLoopSourceRef, mode: *const c_void);
    fn CFRunLoopStop(run_loop: CFRunLoopRef);
    fn CFRunLoopRunInMode(
        mode: *const c_void,
        seconds: f64,
        return_after_source_handled: bool,
    ) -> i32;
    fn CFRelease(object: *const c_void);
    static kCFRunLoopDefaultMode: *const c_void;
    static kCFRunLoopCommonModes: *const c_void;
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
}

struct TapState {
    tx: flume::Sender<Notice>,
    coalesce: Arc<MouseCoalesce>,
    tap: AtomicPtr<c_void>,
    modifiers: AtomicU8,
    caps: AtomicBool,
}

#[derive(Default, Clone, Copy)]
struct Seed {
    modifiers: u8,
    caps: bool,
}

pub(super) struct MacBackend {
    run_loop: Arc<AtomicUsize>,
    loop_ready: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    seed_tx: Option<std::sync::mpsc::Sender<Seed>>,
    thread: Option<JoinHandle<()>>,
}

impl MacBackend {
    pub(super) fn seed(&mut self, held: &[Keycode]) {
        if let Some(tx) = self.seed_tx.take() {
            let modifiers = MODIFIER_KEYS
                .iter()
                .enumerate()
                .filter(|(_, key)| held.contains(key))
                .fold(0, |mask, (index, _)| mask | (1 << index));
            let _ = tx.send(Seed {
                modifiers,
                caps: held.contains(&Keycode::CapsLock),
            });
        }
    }
}

impl Drop for MacBackend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(tx) = self.seed_tx.take() {
            let _ = tx.send(Seed::default());
        }
        let run_loop = self.run_loop.load(Ordering::Acquire) as *mut c_void;
        while !self.finished.load(Ordering::Acquire) {
            if self.loop_ready.load(Ordering::Acquire) && !run_loop.is_null() {
                unsafe { CFRunLoopStop(run_loop) };
            }
            thread::yield_now();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct FinishedGuard(Arc<AtomicBool>);

impl Drop for FinishedGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn timebase() -> (u32, u32) {
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = MachTimebaseInfo { numer: 1, denom: 1 };
        let result = unsafe { mach_timebase_info(&mut info) };
        if result == 0 && info.denom != 0 {
            (info.numer, info.denom)
        } else {
            (1, 1)
        }
    })
}

fn mach_now_ns() -> u64 {
    let (numer, denom) = timebase();
    let ticks = unsafe { mach_absolute_time() };
    ((u128::from(ticks) * u128::from(numer)) / u128::from(denom)) as u64
}

unsafe fn event_instant(event: CGEventRef) -> Instant {
    let now = Instant::now();
    let timestamp = unsafe { CGEventGetTimestamp(event) };
    if timestamp == 0 {
        return now;
    }
    let age_ns = mach_now_ns().saturating_sub(timestamp);
    if age_ns > 2_000_000_000 {
        return now;
    }
    now.checked_sub(Duration::from_nanos(age_ns)).unwrap_or(now)
}

fn modifier_mask(flags: u64) -> u8 {
    let mut mask = 0;
    let checks = [
        (LEFT_SHIFT_DEVICE, SHIFT_FLAG),
        (RIGHT_SHIFT_DEVICE, SHIFT_FLAG),
        (LEFT_CONTROL_DEVICE, CONTROL_FLAG),
        (RIGHT_CONTROL_DEVICE, CONTROL_FLAG),
        (LEFT_OPTION_DEVICE, OPTION_FLAG),
        (RIGHT_OPTION_DEVICE, OPTION_FLAG),
        (LEFT_COMMAND_DEVICE, COMMAND_FLAG),
        (RIGHT_COMMAND_DEVICE, COMMAND_FLAG),
    ];
    for (index, (device, flag)) in checks.into_iter().enumerate() {
        if flags & device != 0 && flags & flag != 0 {
            mask |= 1 << index;
        }
    }
    mask
}

fn is_modifier_keycode(keycode: u16) -> bool {
    matches!(
        keycode,
        0x37 | 0x38 | 0x3A | 0x3B | 0x3C | 0x3D | 0x3E | 0x90
    )
}

fn map_keycode(code: u16) -> Option<Keycode> {
    use Keycode::*;
    Some(match code {
        0x001D => Key0,
        0x0012 => Key1,
        0x0013 => Key2,
        0x0014 => Key3,
        0x0015 => Key4,
        0x0017 => Key5,
        0x0016 => Key6,
        0x001A => Key7,
        0x001C => Key8,
        0x0019 => Key9,
        0x0000 => A,
        0x000B => B,
        0x0008 => C,
        0x0002 => D,
        0x000E => E,
        0x0003 => F,
        0x0005 => G,
        0x0004 => H,
        0x0022 => I,
        0x0026 => J,
        0x0028 => K,
        0x0025 => L,
        0x002E => M,
        0x002D => N,
        0x001F => O,
        0x0023 => P,
        0x000C => Q,
        0x000F => R,
        0x0001 => S,
        0x0011 => T,
        0x0020 => U,
        0x0009 => V,
        0x000D => W,
        0x0007 => X,
        0x0010 => Y,
        0x0006 => Z,
        0x007A => F1,
        0x0078 => F2,
        0x0063 => F3,
        0x0076 => F4,
        0x0060 => F5,
        0x0061 => F6,
        0x0062 => F7,
        0x0064 => F8,
        0x0065 => F9,
        0x006D => F10,
        0x0067 => F11,
        0x006F => F12,
        0x0069 => F13,
        0x006B => F14,
        0x0071 => F15,
        0x006A => F16,
        0x0040 => F17,
        0x004F => F18,
        0x0050 => F19,
        0x005A => F20,
        0x0052 => Numpad0,
        0x0053 => Numpad1,
        0x0054 => Numpad2,
        0x0055 => Numpad3,
        0x0056 => Numpad4,
        0x0057 => Numpad5,
        0x0058 => Numpad6,
        0x0059 => Numpad7,
        0x005B => Numpad8,
        0x005C => Numpad9,
        0x0045 => NumpadAdd,
        0x004E => NumpadSubtract,
        0x004B => NumpadDivide,
        0x0043 => NumpadMultiply,
        0x0051 => NumpadEquals,
        0x004C => NumpadEnter,
        0x0041 => NumpadDecimal,
        0x0035 => Escape,
        0x0031 => Space,
        0x003B => LControl,
        0x003E => RControl,
        0x0038 => LShift,
        0x003C => RShift,
        0x003A => LOption,
        0x003D => ROption,
        0x0037 => Command,
        0x0090 => RCommand,
        0x0024 => Enter,
        0x007E => Up,
        0x007D => Down,
        0x007B => Left,
        0x007C => Right,
        0x0033 => Backspace,
        0x0039 => CapsLock,
        0x0030 => Tab,
        0x0073 => Home,
        0x0077 => End,
        0x0074 => PageUp,
        0x0079 => PageDown,
        0x0072 => Insert,
        0x0075 => Delete,
        0x0032 => Grave,
        0x001B => Minus,
        0x0018 => Equal,
        0x0021 => LeftBracket,
        0x001E => RightBracket,
        0x002A => BackSlash,
        0x0029 => Semicolon,
        0x0027 => Apostrophe,
        0x002B => Comma,
        0x002F => Dot,
        0x002C => Slash,
        _ => return None,
    })
}

unsafe extern "C" fn tap_callback(
    _proxy: CGEventTapProxy,
    event_type: u32,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef {
    if user_info.is_null() {
        return event;
    }
    unsafe {
        let state = &*(user_info as *const TapState);
        if event_type == TAP_DISABLED_BY_TIMEOUT || event_type == TAP_DISABLED_BY_USER_INPUT {
            let tap = state.tap.load(Ordering::Acquire);
            if !tap.is_null() {
                CGEventTapEnable(tap, 1);
                if CGEventTapIsEnabled(tap) == 0 {
                    let _ = state.tx.send(Notice::Unavailable);
                } else {
                    let _ = state.tx.send(Notice::Resync);
                }
            }
            return event;
        }
        if event.is_null() {
            return event;
        }
        match event_type {
            KEY_DOWN | KEY_UP => {
                if event_type == KEY_DOWN
                    && CGEventGetIntegerValueField(event, KEYBOARD_AUTOREPEAT_FIELD) != 0
                {
                    return event;
                }
                let keycode = CGEventGetIntegerValueField(event, KEYBOARD_KEYCODE_FIELD) as u16;
                if let Some(key) = map_keycode(keycode) {
                    let at = event_instant(event);
                    let _ = state.tx.send(Notice::Key {
                        key,
                        down: event_type == KEY_DOWN,
                        at,
                    });
                }
            }
            FLAGS_CHANGED => {
                let flags = CGEventGetFlags(event);
                let keycode = CGEventGetIntegerValueField(event, KEYBOARD_KEYCODE_FIELD) as u16;
                let at = event_instant(event);
                let new_mask = modifier_mask(flags);
                let old_mask = state.modifiers.swap(new_mask, Ordering::AcqRel);
                let changed = old_mask ^ new_mask;
                for (index, key) in MODIFIER_KEYS.iter().enumerate() {
                    if changed & (1 << index) != 0 {
                        let down = new_mask & (1 << index) != 0;
                        let _ = state.tx.send(Notice::Key {
                            key: *key,
                            down,
                            at,
                        });
                    }
                }
                if keycode == CAPS_LOCK_KEYCODE {
                    let down = CGEventSourceKeyState(COMBINED_STATE, keycode);
                    if state.caps.swap(down, Ordering::AcqRel) != down {
                        let _ = state.tx.send(Notice::Key {
                            key: Keycode::CapsLock,
                            down,
                            at,
                        });
                    }
                } else if !is_modifier_keycode(keycode) && map_keycode(keycode).is_none() {
                    return event;
                }
            }
            LEFT_MOUSE_DOWN | LEFT_MOUSE_UP | RIGHT_MOUSE_DOWN | RIGHT_MOUSE_UP
            | OTHER_MOUSE_DOWN | OTHER_MOUSE_UP | MOUSE_MOVED | LEFT_MOUSE_DRAGGED
            | RIGHT_MOUSE_DRAGGED | OTHER_MOUSE_DRAGGED | SCROLL_WHEEL | TABLET_POINTER
            | TABLET_PROXIMITY => state.coalesce.notice(&state.tx),
            _ => {}
        }
    }
    event
}

#[allow(clippy::too_many_arguments)]
fn run(
    _keyboard_capture: bool,
    coalesce: Arc<MouseCoalesce>,
    tx: flume::Sender<Notice>,
    ready: std::sync::mpsc::Sender<bool>,
    seed_rx: std::sync::mpsc::Receiver<Seed>,
    run_loop_slot: Arc<AtomicUsize>,
    loop_ready: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
) {
    let _finished = FinishedGuard(finished);
    let _ = timebase();
    let state = Arc::new(TapState {
        tx,
        coalesce,
        tap: AtomicPtr::new(ptr::null_mut()),
        modifiers: AtomicU8::new(0),
        caps: AtomicBool::new(false),
    });
    let mask = KEY_EVENT_MASK | MOUSE_EVENT_MASK;
    let tap = unsafe {
        CGEventTapCreate(
            SESSION_TAP,
            HEAD_INSERT,
            LISTEN_ONLY,
            mask,
            tap_callback,
            Arc::as_ptr(&state) as *mut c_void,
        )
    };
    if tap.is_null() {
        let _ = ready.send(false);
        return;
    }
    state.tap.store(tap, Ordering::Release);
    let run_loop = unsafe {
        let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
        let run_loop = CFRunLoopGetCurrent();
        CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
        CFRelease(source as *const c_void);
        run_loop
    };
    run_loop_slot.store(run_loop as usize, Ordering::Release);
    if ready.send(true).is_err() {
        unsafe {
            CGEventTapEnable(tap, 0);
            CFMachPortInvalidate(tap);
            CFRelease(tap as *const c_void);
        }
        return;
    }
    let seed = seed_rx.recv().unwrap_or_default();
    state.modifiers.store(seed.modifiers, Ordering::Release);
    state.caps.store(seed.caps, Ordering::Release);
    let mode = unsafe { kCFRunLoopDefaultMode };
    if !stop.load(Ordering::Acquire) {
        let _ = unsafe { CFRunLoopRunInMode(mode, 0.05, false) };
    }
    while !stop.load(Ordering::Acquire) {
        loop_ready.store(true, Ordering::Release);
        let _ = unsafe { CFRunLoopRunInMode(mode, 1.0e9, false) };
    }
    unsafe {
        CGEventTapEnable(tap, 0);
        CFMachPortInvalidate(tap);
        CFRelease(tap as *const c_void);
    }
    drop(state);
}

pub(super) fn start(
    keyboard_capture: bool,
    coalesce: Arc<MouseCoalesce>,
) -> Option<(flume::Receiver<Notice>, MacBackend)> {
    // A listen-only tap is itself an Accessibility/Input Monitoring listen
    // attempt, so do not create one when the user turned keyboard capture off.
    if !keyboard_capture {
        return None;
    }
    let (tx, rx) = flume::unbounded::<Notice>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (seed_tx, seed_rx) = std::sync::mpsc::channel::<Seed>();
    let run_loop = Arc::new(AtomicUsize::new(0));
    let loop_ready = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let thread = {
        let coalesce = coalesce.clone();
        let run_loop = run_loop.clone();
        let loop_ready = loop_ready.clone();
        let stop = stop.clone();
        let finished = finished.clone();
        thread::Builder::new()
            .name("cursor-input-tap".to_string())
            .spawn(move || {
                run(
                    keyboard_capture,
                    coalesce,
                    tx,
                    ready_tx,
                    seed_rx,
                    run_loop,
                    loop_ready,
                    stop,
                    finished,
                );
            })
    };
    let Ok(thread) = thread else {
        return None;
    };
    match ready_rx.recv() {
        Ok(true) => Some((
            rx,
            MacBackend {
                run_loop,
                loop_ready,
                stop,
                finished,
                seed_tx: Some(seed_tx),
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
    fn modifier_mask_tracks_left_and_right_modifiers() {
        assert_eq!(modifier_mask(SHIFT_FLAG | LEFT_SHIFT_DEVICE), 1);
        assert_eq!(modifier_mask(SHIFT_FLAG | RIGHT_SHIFT_DEVICE), 2);
        assert_eq!(modifier_mask(CONTROL_FLAG | LEFT_CONTROL_DEVICE), 4);
        assert_eq!(modifier_mask(CONTROL_FLAG | RIGHT_CONTROL_DEVICE), 8);
        assert_eq!(modifier_mask(OPTION_FLAG | LEFT_OPTION_DEVICE), 16);
        assert_eq!(modifier_mask(OPTION_FLAG | RIGHT_OPTION_DEVICE), 32);
        assert_eq!(modifier_mask(COMMAND_FLAG | LEFT_COMMAND_DEVICE), 64);
        assert_eq!(modifier_mask(COMMAND_FLAG | RIGHT_COMMAND_DEVICE), 128);
        assert_eq!(modifier_mask(SHIFT_FLAG), 0);
    }

    #[test]
    fn keycode_mapping_matches_device_query_set() {
        assert_eq!(map_keycode(0x00), Some(Keycode::A));
        assert_eq!(map_keycode(0x37), Some(Keycode::Command));
        assert_eq!(map_keycode(0x09), Some(Keycode::V));
        assert_eq!(map_keycode(0x3F), None);
        assert_eq!(map_keycode(0x47), None);
    }

    #[test]
    fn disabled_keyboard_capture_does_not_create_a_tap() {
        assert!(start(false, Arc::new(MouseCoalesce::default())).is_none());
    }
}
