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

    fn code(self) -> Code {
        match self {
            Self::Copy => Code::KeyC,
            Self::Save => Code::KeyS,
            Self::Annotate => Code::KeyE,
            Self::Upload | Self::LinkOptions => Code::KeyU,
            Self::Close => Code::KeyW,
            Self::QuickLook => Code::Space,
        }
    }

    pub fn hotkey(self) -> HotKey {
        let modifier = if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        };
        match self {
            Self::QuickLook => HotKey::new(None, self.code()),
            Self::LinkOptions => HotKey::new(Some(modifier | Modifiers::ALT), self.code()),
            _ => HotKey::new(Some(modifier), self.code()),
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

    pub fn from_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.hotkey().id() == id)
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
#[derive(Default)]
pub struct HoverKeys {
    held: Vec<HotKey>,
}

impl HoverKeys {
    pub fn is_held(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn hold(&mut self, cx: &mut gpui::App) {
        if self.is_held() {
            return;
        }
        let keys: Vec<HotKey> = Key::ALL
            .iter()
            .filter(|key| key.held())
            .map(|key| key.hotkey())
            .collect();
        self.held = crate::hotkeys::hold(&keys, cx);
        if self.held.len() < keys.len() {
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
        crate::hotkeys::release(&self.held, cx);
        self.held.clear();
    }

    /// Lets go of Space alone, for the rest of the hover.
    pub fn release_space(&mut self, cx: &mut gpui::App) {
        let space = Key::QuickLook.hotkey();
        if let Some(index) = self.held.iter().position(|key| key.id() == space.id()) {
            crate::hotkeys::release(&[space], cx);
            self.held.remove(index);
        }
    }

    pub fn owns(&self, id: u32) -> bool {
        self.held.iter().any(|hotkey| hotkey.id() == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_its_own_combo_and_round_trips_by_id() {
        let ids: Vec<u32> = Key::ALL.iter().map(|key| key.hotkey().id()).collect();
        for (index, id) in ids.iter().enumerate() {
            assert!(!ids[index + 1..].contains(id));
            assert_eq!(Key::from_id(*id), Some(Key::ALL[index]));
        }
        assert_eq!(Key::from_id(0), None);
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
        assert!(!keys.is_held());
    }
}
