//! The card's keys (⌘C, ⌘S, ⌘E, ⌘U, ⌥⌘U, ⌘W and Space; Ctrl on Windows
//! and Linux, which has no Ctrl+W) work only while the pointer is over a card. The card never takes
//! the keyboard, so the keys are held as system shortcuts for exactly that
//! long: registered when the pointer enters a card, released when it leaves.
//! The app the person is typing in gets them back the moment it does.
//!
//! Presses arrive through the one global shortcut handler in
//! `crate::hotkeys`, which hands them to `screenshot_card::hotkey_event`.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Copy,
    Save,
    Annotate,
    Upload,
    /// Get link with a name and organization chosen first.
    LinkOptions,
    Close,
    QuickLook,
}

impl Key {
    pub const ALL: [Self; 7] = [
        Self::Copy,
        Self::Save,
        Self::Annotate,
        Self::Upload,
        Self::LinkOptions,
        Self::Close,
        Self::QuickLook,
    ];

    /// The key's place on a US keyboard.
    fn us_code(self) -> Code {
        match self {
            Self::Copy => Code::KeyC,
            Self::Save => Code::KeyS,
            Self::Annotate => Code::KeyE,
            Self::Upload | Self::LinkOptions => Code::KeyU,
            Self::Close => Code::KeyW,
            Self::QuickLook => Code::Space,
        }
    }

    /// The letter the key is named after.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn letter(self) -> Option<char> {
        match self {
            Self::Copy => Some('c'),
            Self::Save => Some('s'),
            Self::Annotate => Some('e'),
            Self::Upload | Self::LinkOptions => Some('u'),
            Self::Close => Some('w'),
            Self::QuickLook => None,
        }
    }

    /// macOS matches a system shortcut by key position, so ⌘C is held on the
    /// key that types C with ⌘ down in the current layout. Windows and X11
    /// already map the letter through the layout. Main thread only: macOS
    /// reads the layout there.
    fn layout_code(self) -> Code {
        #[cfg(target_os = "macos")]
        if let Some(code) = self.letter().and_then(layout::current_key_for) {
            return code;
        }
        self.us_code()
    }

    /// The combo on a US keyboard.
    pub fn hotkey(self) -> HotKey {
        self.hotkey_on(self.us_code())
    }

    /// The combo for the current keyboard layout, which is what the card
    /// holds.
    fn layout_hotkey(self) -> HotKey {
        self.hotkey_on(self.layout_code())
    }

    fn hotkey_on(self, code: Code) -> HotKey {
        let modifier = if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        };
        match self {
            Self::QuickLook => HotKey::new(None, code),
            Self::LinkOptions => HotKey::new(Some(modifier | Modifiers::ALT), code),
            _ => HotKey::new(Some(modifier), code),
        }
    }

    /// The chips a tooltip shows, in [`crate::ui::kbd::kbd_symbol`] names.
    pub fn chips(self) -> &'static [&'static str] {
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        match (self, modifier) {
            (Self::Copy, "cmd") => &["cmd", "C"],
            (Self::Save, "cmd") => &["cmd", "S"],
            (Self::Annotate, "cmd") => &["cmd", "E"],
            (Self::Upload, "cmd") => &["cmd", "U"],
            (Self::LinkOptions, "cmd") => &["alt", "cmd", "U"],
            (Self::Close, "cmd") => &["cmd", "W"],
            (Self::Copy, _) => &["ctrl", "C"],
            (Self::Save, _) => &["ctrl", "S"],
            (Self::Annotate, _) => &["ctrl", "E"],
            (Self::Upload, _) => &["ctrl", "U"],
            (Self::LinkOptions, _) => &["ctrl", "alt", "U"],
            (Self::Close, _) if cfg!(target_os = "linux") => &[],
            (Self::Close, _) => &["ctrl", "W"],
            (Self::QuickLook, _) => &["Space"],
        }
    }

    /// Whether the card holds this key while the pointer is over it. On
    /// Linux the card leaves Ctrl+W alone: it is the close key of the app
    /// being typed in, which holding it would take away.
    pub fn held(self) -> bool {
        !(cfg!(target_os = "linux") && self == Self::Close)
    }
}

/// Registered while the pointer is over a card, through the app's one
/// global shortcut manager (`crate::hotkeys::hold`).
/// Each held key keeps the combo it was registered with, so a layout switch
/// during the hover cannot change which key a press belongs to.
#[derive(Default)]
pub struct HoverKeys {
    held: Vec<(Key, HotKey)>,
}

impl HoverKeys {
    pub fn is_held(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn hold(&mut self, cx: &mut gpui::App) {
        if self.is_held() {
            return;
        }
        let keys: Vec<(Key, HotKey)> = Key::ALL
            .into_iter()
            .filter(|key| key.held())
            .map(|key| (key, key.layout_hotkey()))
            .collect();
        let combos: Vec<HotKey> = keys.iter().map(|(_, hotkey)| *hotkey).collect();
        let held = crate::hotkeys::hold(&combos, cx);
        self.held = keys
            .into_iter()
            .filter(|(_, hotkey)| held.iter().any(|held| held.id() == hotkey.id()))
            .collect();
        if self.held.len() < combos.len() {
            tracing::debug!(
                held = self.held.len(),
                "some screenshot card keys belong to other shortcuts"
            );
        }
    }

    pub fn release(&mut self, cx: &mut gpui::App) {
        if self.held.is_empty() {
            return;
        }
        let combos: Vec<HotKey> = self.held.iter().map(|(_, hotkey)| *hotkey).collect();
        crate::hotkeys::release(&combos, cx);
        self.held.clear();
    }

    /// Lets go of Space alone, for the rest of the hover.
    pub fn release_space(&mut self, cx: &mut gpui::App) {
        if let Some(index) = self
            .held
            .iter()
            .position(|(key, _)| *key == Key::QuickLook)
        {
            let (_, space) = self.held.remove(index);
            crate::hotkeys::release(&[space], cx);
        }
    }

    /// The held key a shortcut press belongs to.
    pub fn key(&self, id: u32) -> Option<Key> {
        self.held
            .iter()
            .find(|(_, hotkey)| hotkey.id() == id)
            .map(|(key, _)| *key)
    }

    pub fn owns(&self, id: u32) -> bool {
        self.key(id).is_some()
    }

    pub fn holds(&self, key: Key) -> bool {
        self.combo(key).is_some()
    }

    /// The combo `key` is held on.
    pub fn combo(&self, key: Key) -> Option<HotKey> {
        self.held
            .iter()
            .find(|(held, _)| *held == key)
            .map(|(_, hotkey)| *hotkey)
    }
}

#[cfg(target_os = "macos")]
mod layout {
    use std::ffi::c_void;

    use global_hotkey::hotkey::Code;

    /// Every key of the main block that types a letter in some layout, by
    /// its macOS virtual key code (`kVK_ANSI_*`).
    const KEYS: [(u16, Code); 47] = [
        (0x00, Code::KeyA),
        (0x01, Code::KeyS),
        (0x02, Code::KeyD),
        (0x03, Code::KeyF),
        (0x04, Code::KeyH),
        (0x05, Code::KeyG),
        (0x06, Code::KeyZ),
        (0x07, Code::KeyX),
        (0x08, Code::KeyC),
        (0x09, Code::KeyV),
        (0x0A, Code::IntlBackslash),
        (0x0B, Code::KeyB),
        (0x0C, Code::KeyQ),
        (0x0D, Code::KeyW),
        (0x0E, Code::KeyE),
        (0x0F, Code::KeyR),
        (0x10, Code::KeyY),
        (0x11, Code::KeyT),
        (0x12, Code::Digit1),
        (0x13, Code::Digit2),
        (0x14, Code::Digit3),
        (0x15, Code::Digit4),
        (0x16, Code::Digit6),
        (0x17, Code::Digit5),
        (0x18, Code::Equal),
        (0x19, Code::Digit9),
        (0x1A, Code::Digit7),
        (0x1B, Code::Minus),
        (0x1C, Code::Digit8),
        (0x1D, Code::Digit0),
        (0x1E, Code::BracketRight),
        (0x1F, Code::KeyO),
        (0x20, Code::KeyU),
        (0x21, Code::BracketLeft),
        (0x22, Code::KeyI),
        (0x23, Code::KeyP),
        (0x25, Code::KeyL),
        (0x26, Code::KeyJ),
        (0x27, Code::Quote),
        (0x28, Code::KeyK),
        (0x29, Code::Semicolon),
        (0x2A, Code::Backslash),
        (0x2B, Code::Comma),
        (0x2C, Code::Slash),
        (0x2D, Code::KeyN),
        (0x2E, Code::KeyM),
        (0x2F, Code::Period),
    ];

    const K_UC_KEY_ACTION_DOWN: u16 = 0;
    /// `cmdKey >> 8`: the layout's ⌘ table, which is what "Dvorak - QWERTY ⌘"
    /// and non-Latin layouts change.
    const COMMAND_MODIFIER_STATE: u32 = 1;
    const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        static kTISPropertyUnicodeKeyLayoutData: *const c_void;
        fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
        fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut c_void;
        fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
        fn LMGetKbdType() -> u8;
        fn UCKeyTranslate(
            layout: *const c_void,
            virtual_key_code: u16,
            key_action: u16,
            modifier_key_state: u32,
            keyboard_type: u32,
            options: u32,
            dead_key_state: *mut u32,
            max_length: usize,
            actual_length: *mut usize,
            chars: *mut u16,
        ) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFRelease(object: *const c_void);
    }

    /// The key that types `letter` with ⌘ held in the current layout, or in
    /// the ASCII layout an input method types shortcuts with.
    pub(super) fn current_key_for(letter: char) -> Option<Code> {
        // SAFETY: both calls return a +1 input source or null; `key_in`
        // releases it.
        unsafe {
            key_in(TISCopyCurrentKeyboardLayoutInputSource(), letter)
                .or_else(|| key_in(TISCopyCurrentASCIICapableKeyboardLayoutInputSource(), letter))
        }
    }

    /// Takes ownership of `source` (a +1 `TISInputSourceRef` or null).
    pub(super) unsafe fn key_in(source: *mut c_void, letter: char) -> Option<Code> {
        if source.is_null() {
            return None;
        }
        // SAFETY: `source` is a live input source; the layout data it owns
        // stays alive until it is released below.
        let found = unsafe {
            let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
            if data.is_null() {
                None
            } else {
                let layout = CFDataGetBytePtr(data).cast::<c_void>();
                let keyboard_type = u32::from(LMGetKbdType());
                KEYS.iter()
                    .find(|(key_code, _)| typed(layout, *key_code, keyboard_type) == Some(letter))
                    .map(|(_, code)| *code)
            }
        };
        // SAFETY: balances the copy the caller handed over.
        unsafe { CFRelease(source) };
        found
    }

    /// The single character `key_code` types with ⌘ held, lowercased.
    unsafe fn typed(layout: *const c_void, key_code: u16, keyboard_type: u32) -> Option<char> {
        let mut dead_key_state = 0;
        let mut length = 0;
        let mut chars = [0u16; 4];
        // SAFETY: `layout` is a `UCKeyboardLayout`, every out pointer is a
        // local, and `chars` holds `max_length` units.
        let status = unsafe {
            UCKeyTranslate(
                layout,
                key_code,
                K_UC_KEY_ACTION_DOWN,
                COMMAND_MODIFIER_STATE,
                keyboard_type,
                K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK,
                &mut dead_key_state,
                chars.len(),
                &mut length,
                chars.as_mut_ptr(),
            )
        };
        if status != 0 || length != 1 {
            return None;
        }
        char::from_u32(u32::from(chars[0])).map(|letter| letter.to_ascii_lowercase())
    }

    #[cfg(test)]
    pub(super) mod tests {
        use std::ffi::{CStr, c_char, c_void};

        #[link(name = "Carbon", kind = "framework")]
        unsafe extern "C" {
            static kTISPropertyInputSourceID: *const c_void;
            fn TISCreateInputSourceList(properties: *const c_void, all: u8) -> *const c_void;
            fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
        }

        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFArrayGetCount(array: *const c_void) -> isize;
            fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *mut c_void;
            fn CFRetain(object: *const c_void) -> *const c_void;
            fn CFRelease(object: *const c_void);
            fn CFStringGetCString(
                string: *const c_void,
                buffer: *mut c_char,
                size: isize,
                encoding: u32,
            ) -> u8;
        }

        const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

        /// A +1 reference to an installed layout, by input source ID.
        pub fn installed_layout(id: &str) -> *mut c_void {
            // SAFETY: the list is a +1 CFArray of input sources; the match is
            // retained before the list is released.
            unsafe {
                let list = TISCreateInputSourceList(std::ptr::null(), 1);
                assert!(!list.is_null(), "no input sources");
                let mut found = std::ptr::null_mut();
                for index in 0..CFArrayGetCount(list) {
                    let source = CFArrayGetValueAtIndex(list, index);
                    let name = TISGetInputSourceProperty(source, kTISPropertyInputSourceID);
                    let mut buffer = [0 as c_char; 256];
                    if !name.is_null()
                        && CFStringGetCString(
                            name,
                            buffer.as_mut_ptr(),
                            buffer.len() as isize,
                            K_CF_STRING_ENCODING_UTF8,
                        ) != 0
                        && CStr::from_ptr(buffer.as_ptr()).to_bytes() == id.as_bytes()
                    {
                        found = CFRetain(source).cast_mut();
                        break;
                    }
                }
                CFRelease(list);
                assert!(!found.is_null(), "{id} is not installed");
                found
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_its_own_combo() {
        let ids: Vec<u32> = Key::ALL.iter().map(|key| key.hotkey().id()).collect();
        for (index, id) in ids.iter().enumerate() {
            assert!(!ids[index + 1..].contains(id));
        }
    }

    /// #5376: on Dvorak the key labelled C sits where QWERTY has I, so ⌘C
    /// held on the QWERTY C key never fired for the person pressing ⌘C.
    #[cfg(target_os = "macos")]
    #[test]
    fn card_keys_follow_the_keyboard_layout() {
        let key_in = |id: &str, letter: char| {
            // SAFETY: `installed_layout` hands over a +1 reference.
            unsafe { layout::key_in(layout::tests::installed_layout(id), letter) }
        };
        let dvorak = "com.apple.keylayout.Dvorak";
        assert_eq!(key_in(dvorak, 'c'), Some(Code::KeyI));
        assert_eq!(key_in(dvorak, 's'), Some(Code::Semicolon));
        assert_eq!(key_in(dvorak, 'e'), Some(Code::KeyD));
        assert_eq!(key_in(dvorak, 'u'), Some(Code::KeyF));
        assert_eq!(key_in(dvorak, 'w'), Some(Code::Comma));
        // This layout types shortcuts on the QWERTY keys.
        let qwerty_command = "com.apple.keylayout.DVORAK-QWERTYCMD";
        assert_eq!(key_in(qwerty_command, 'c'), Some(Code::KeyC));
        assert_eq!(key_in(qwerty_command, 'w'), Some(Code::KeyW));
        for letter in ['c', 's', 'e', 'u', 'w'] {
            let us = key_in("com.apple.keylayout.US", letter);
            let expected = Key::ALL
                .into_iter()
                .find(|key| key.letter() == Some(letter))
                .map(Key::us_code);
            assert_eq!(us, expected, "{letter}");
        }
    }

    #[test]
    fn only_quick_look_goes_without_a_modifier() {
        for key in Key::ALL {
            let modifiers = key.hotkey().mods;
            assert_eq!(modifiers.is_empty(), key == Key::QuickLook, "{key:?}");
            assert_eq!(key.chips().is_empty(), !key.held(), "{key:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn on_linux_the_card_leaves_ctrl_w_alone() {
        assert!(Key::Close.chips().is_empty());
        assert!(!Key::Close.held());
        for key in Key::ALL.into_iter().filter(|key| *key != Key::Close) {
            assert!(key.held(), "{key:?}");
        }
    }

    #[test]
    fn nothing_is_owned_before_a_hover() {
        let keys = HoverKeys::default();
        assert!(!keys.owns(Key::Copy.hotkey().id()));
        assert_eq!(keys.key(Key::Copy.hotkey().id()), None);
        assert!(!keys.holds(Key::QuickLook));
        assert!(!keys.is_held());
    }
}
