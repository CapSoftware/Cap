//! Space is the one card key with no modifier, so while the pointer rests on
//! a card it would be taken from whatever app the person is typing in. It
//! opens the preview only while no other key has gone down since the pointer
//! arrived on the card; after that it goes back to the app until the pointer
//! leaves. This watches the keyboard for that, without any permission: on
//! macOS through the system's key-down count, elsewhere by looking at which
//! keys are down.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

/// How often the keyboard is looked at while a card is hovered.
pub const EVERY: Duration = Duration::from_millis(15);

#[derive(Default)]
pub struct Typing {
    /// Card keys pressed during this hover: the card's own, not typing.
    ours: AtomicU32,
    typed: AtomicBool,
    keys: Mutex<Option<Keys>>,
}

impl Typing {
    /// Starts looking at the keyboard, off the main thread (on X11 it opens
    /// a connection). False where the keyboard cannot be watched.
    pub fn begin(&self) -> bool {
        let Some(keys) = Keys::start() else {
            return false;
        };
        if let Ok(mut slot) = self.keys.lock() {
            *slot = Some(keys);
        }
        true
    }

    /// One of the card's own keys went down.
    pub fn card_key(&self) {
        self.ours.fetch_add(1, Ordering::SeqCst);
    }

    /// True once a key other than the card's has gone down. `settled` asks
    /// for an answer from this look alone, for when every card key press
    /// so far has already been counted.
    pub fn typed(&self, settled: bool) -> bool {
        if self.typed.load(Ordering::SeqCst) {
            return true;
        }
        let ours = self.ours.load(Ordering::SeqCst);
        let typed = self
            .keys
            .lock()
            .ok()
            .and_then(|mut keys| keys.as_mut().map(|keys| keys.typed(ours, settled)))
            .unwrap_or(false);
        if typed {
            self.typed.store(true, Ordering::SeqCst);
        }
        typed
    }
}

/// From the session's key-down count (macOS): `downs` key-downs since the
/// pointer reached the card, `ours` of them the card's own keys. More than
/// that is typing once two looks in a row see it, since a card key's
/// shortcut reaches Cap a moment after the count moves, or on one look when
/// every card key press so far is `settled` (counted). `over` carries the
/// looks in a row between calls.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn counted_typing(downs: u32, ours: u32, over: &mut u8, settled: bool) -> bool {
    if downs <= ours {
        *over = 0;
        return false;
    }
    *over = over.saturating_add(1);
    settled || *over >= 2
}

/// From the keys down right now (Windows, X11): a key that is not in `skip`
/// (Space, modifiers) while none of `shortcut` (Ctrl, Alt, Super) is.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn typing_in<K: PartialEq>(down: &[K], skip: &[K], shortcut: &[K]) -> bool {
    !down.iter().any(|key| shortcut.contains(key)) && down.iter().any(|key| !skip.contains(key))
}

/// Whether the card acts on a card key that went down. Space after typing
/// goes back to the app instead.
pub fn card_takes(space: bool, typed: bool) -> bool {
    !space || !typed
}

#[cfg(target_os = "macos")]
use mac::Keys;
#[cfg(windows)]
use win::Keys;
#[cfg(all(unix, not(target_os = "macos")))]
use x11::Keys;

#[cfg(target_os = "macos")]
mod mac {
    /// `kCGEventSourceStateCombinedSessionState`
    const SESSION: i32 = 0;
    /// `kCGEventKeyDown`
    const KEY_DOWN: u32 = 10;
    /// `kCGHIDEventTap`
    const HID: u32 = 0;
    const SPACE: u16 = 49;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceCounterForEventType(state: i32, event_type: u32) -> u32;
        fn CGEventCreateKeyboardEvent(
            source: *const std::ffi::c_void,
            key: u16,
            down: bool,
        ) -> *mut std::ffi::c_void;
        fn CGEventPost(tap: u32, event: *mut std::ffi::c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const std::ffi::c_void);
    }

    fn key_downs() -> u32 {
        unsafe { CGEventSourceCounterForEventType(SESSION, KEY_DOWN) }
    }

    /// Every key that goes down in the session counts, the card's own keys
    /// included (they are counted before their shortcut reaches Cap).
    pub struct Keys {
        start: u32,
        /// Looks in a row that saw more key-downs than card keys.
        over: u8,
    }

    impl Keys {
        pub fn start() -> Option<Self> {
            Some(Self {
                start: key_downs(),
                over: 0,
            })
        }

        pub fn typed(&mut self, ours: u32, settled: bool) -> bool {
            let downs = key_downs().wrapping_sub(self.start);
            super::counted_typing(downs, ours, &mut self.over, settled)
        }
    }

    /// Types the Space the card's shortcut took, once it is no longer held.
    /// The system only lets this through when Cap has Accessibility access.
    pub fn give_back_space() {
        for down in [true, false] {
            unsafe {
                let event = CGEventCreateKeyboardEvent(std::ptr::null(), SPACE, down);
                if !event.is_null() {
                    CGEventPost(HID, event);
                    CFRelease(event);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::give_back_space;
#[cfg(windows)]
pub use win::give_back_space;

#[cfg(all(unix, not(target_os = "macos")))]
pub use x11::give_back_space;

/// A key other than Space, a modifier, or a mouse button that is down while
/// no Ctrl, Alt or Windows key is: typing rather than a shortcut.
#[cfg(windows)]
mod win {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VK_CAPITAL, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
        VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
    };

    /// Types the Space the card's shortcut took, once it is no longer held.
    pub fn give_back_space() {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_SPACE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [key(0), key(KEYEVENTF_KEYUP)];
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
    }

    fn down(key: u16) -> bool {
        (unsafe { GetAsyncKeyState(i32::from(key)) } as u16 & 0x8000) != 0
    }

    pub struct Keys;

    impl Keys {
        pub fn start() -> Option<Self> {
            Some(Self)
        }

        pub fn typed(&mut self, _ours: u32, _settled: bool) -> bool {
            let skip = [
                VK_SPACE,
                VK_SHIFT,
                VK_LSHIFT,
                VK_RSHIFT,
                VK_CONTROL,
                VK_LCONTROL,
                VK_RCONTROL,
                VK_MENU,
                VK_LMENU,
                VK_RMENU,
                VK_LWIN,
                VK_RWIN,
                VK_CAPITAL,
            ];
            // 0x08 on: 0x01..0x06 are mouse buttons.
            let held: Vec<u16> = (0x08..0xFF).filter(|key| down(*key)).collect();
            super::typing_in(&held, &skip, &[VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN])
        }
    }
}

/// The same on X11, from the server's map of the keys that are down.
#[cfg(all(unix, not(target_os = "macos")))]
mod x11 {
    use x11rb::{connection::Connection as _, protocol::xproto::ConnectionExt as _};

    /// `XK_space`
    const SPACE: u32 = 0x20;
    /// Shift, Lock, Control, Mod1 (Alt) .. Mod5, in the modifier map's order.
    const SHORTCUT_MODIFIERS: [usize; 3] = [2, 3, 6];

    pub struct Keys {
        connection: x11rb::rust_connection::RustConnection,
        /// Keys that are never typing: Space and every modifier.
        skip: Vec<u8>,
        /// Ctrl, Alt and Super: while one is down, a key is a shortcut.
        shortcut: Vec<u8>,
    }

    fn space_keycodes(connection: &x11rb::rust_connection::RustConnection) -> Option<Vec<u8>> {
        let (min, max) = {
            let setup = connection.setup();
            (setup.min_keycode, setup.max_keycode)
        };
        let mapping = connection
            .get_keyboard_mapping(min, max - min + 1)
            .ok()?
            .reply()
            .ok()?;
        let per = usize::from(mapping.keysyms_per_keycode).max(1);
        Some(
            mapping
                .keysyms
                .chunks(per)
                .enumerate()
                .filter(|(_, syms)| syms.contains(&SPACE))
                .map(|(index, _)| min + index as u8)
                .collect(),
        )
    }

    /// Types the Space the card's shortcut took, through the XTEST extension,
    /// a moment after the shortcut is let go so its grab does not take it
    /// again.
    pub fn give_back_space() {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if type_space().is_none() {
                tracing::debug!("the swallowed space could not be typed back");
            }
        });
    }

    fn type_space() -> Option<()> {
        use x11rb::protocol::{
            xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT},
            xtest::ConnectionExt as _,
        };
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        let code = *space_keycodes(&connection)?.first()?;
        for kind in [KEY_PRESS_EVENT, KEY_RELEASE_EVENT] {
            connection
                .xtest_fake_input(kind, code, x11rb::CURRENT_TIME, root, 0, 0, 0)
                .ok()?;
        }
        connection.flush().ok()
    }

    impl Keys {
        pub fn start() -> Option<Self> {
            let (connection, _) = x11rb::connect(None).ok()?;
            let mut skip = space_keycodes(&connection)?;
            let modifiers = connection.get_modifier_mapping().ok()?.reply().ok()?;
            let per = (modifiers.keycodes.len() / 8).max(1);
            let mut shortcut = Vec::new();
            for (index, codes) in modifiers.keycodes.chunks(per).enumerate() {
                let codes = codes.iter().copied().filter(|code| *code != 0);
                if SHORTCUT_MODIFIERS.contains(&index) {
                    shortcut.extend(codes.clone());
                }
                skip.extend(codes);
            }
            Some(Self {
                connection,
                skip,
                shortcut,
            })
        }

        pub fn typed(&mut self, _ours: u32, _settled: bool) -> bool {
            let Some(map) = self
                .connection
                .query_keymap()
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                return false;
            };
            let down = |code: u8| map.keys[usize::from(code / 8)] & (1 << (code % 8)) != 0;
            let held: Vec<u8> = (8..=255u8).filter(|code| down(*code)).collect();
            super::typing_in(&held, &self.skip, &self.shortcut)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_key_downs_past_the_cards_own_count_as_typing() {
        let mut over = 0;
        // Nothing, or only the card's own ⌘C, since the pointer arrived.
        assert!(!counted_typing(0, 0, &mut over, false));
        assert!(!counted_typing(1, 1, &mut over, true));
        // A typed letter shows on the second look in a row, not the first.
        assert!(!counted_typing(1, 0, &mut over, false));
        assert!(counted_typing(1, 0, &mut over, false));
        // A look that sees nothing extra starts the count again.
        let mut over = 0;
        assert!(!counted_typing(2, 1, &mut over, false));
        assert!(!counted_typing(1, 1, &mut over, false));
        assert!(!counted_typing(2, 1, &mut over, false));
    }

    #[test]
    fn a_settled_look_answers_at_once() {
        let mut over = 0;
        assert!(counted_typing(2, 1, &mut over, true));
    }

    #[test]
    fn typing_is_a_plain_key_down_without_a_shortcut_modifier() {
        let (space, shift, ctrl, a) = (0x20u16, 0x10, 0x11, 0x41);
        let skip = [space, shift, ctrl];
        let shortcut = [ctrl];
        assert!(typing_in(&[a], &skip, &shortcut));
        assert!(typing_in(&[shift, a], &skip, &shortcut));
        assert!(!typing_in(&[ctrl, a], &skip, &shortcut), "a shortcut");
        assert!(!typing_in(&[space], &skip, &shortcut));
        assert!(!typing_in(&[shift], &skip, &shortcut));
        assert!(!typing_in::<u16>(&[], &skip, &shortcut));
    }

    #[test]
    fn space_goes_back_only_after_typing() {
        assert!(card_takes(true, false), "Space opens the preview");
        assert!(
            !card_takes(true, true),
            "Space after typing reaches the app"
        );
        assert!(card_takes(false, true), "the card's other keys still work");
        assert!(card_takes(false, false));
    }
}
