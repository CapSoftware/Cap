//! The card's keys (⌘C, ⌘S, ⌘E, ⌘U, ⌘W and Space; Ctrl on Windows and
//! Linux) work only while the pointer is over a card. The card never takes
//! the keyboard, so the keys are held as system shortcuts for exactly that
//! long: registered when the pointer enters a card, released when it leaves.
//! The app the person is typing in gets them back the moment it does.
//!
//! Presses arrive through the one global shortcut handler in
//! `crate::hotkeys`, which hands any id it does not own to [`pressed`].

use global_hotkey::{
    GlobalHotKeyManager,
    hotkey::{Code, HotKey, Modifiers},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Copy,
    Save,
    Annotate,
    Upload,
    Close,
    QuickLook,
}

impl Key {
    pub const ALL: [Self; 6] = [
        Self::Copy,
        Self::Save,
        Self::Annotate,
        Self::Upload,
        Self::Close,
        Self::QuickLook,
    ];

    fn code(self) -> Code {
        match self {
            Self::Copy => Code::KeyC,
            Self::Save => Code::KeyS,
            Self::Annotate => Code::KeyE,
            Self::Upload => Code::KeyU,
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
            (Self::Close, "cmd") => &["cmd", "W"],
            (Self::Copy, _) => &["ctrl", "C"],
            (Self::Save, _) => &["ctrl", "S"],
            (Self::Annotate, _) => &["ctrl", "E"],
            (Self::Upload, _) => &["ctrl", "U"],
            (Self::Close, _) => &["ctrl", "W"],
            (Self::QuickLook, _) => &["Space"],
        }
    }

    pub fn from_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.hotkey().id() == id)
    }
}

/// Registered while the pointer is over a card.
#[derive(Default)]
pub struct HoverKeys {
    manager: Option<GlobalHotKeyManager>,
    held: Vec<HotKey>,
}

impl HoverKeys {
    pub fn is_held(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn hold(&mut self) {
        if self.is_held() {
            return;
        }
        if self.manager.is_none() {
            match GlobalHotKeyManager::new() {
                Ok(manager) => self.manager = Some(manager),
                Err(error) => {
                    tracing::warn!("screenshot card keys unavailable: {error}");
                    return;
                }
            }
        }
        let Some(manager) = &self.manager else {
            return;
        };
        for key in Key::ALL {
            let hotkey = key.hotkey();
            // Another app or one of Cap's own shortcuts may own the combo;
            // that key then stays with its owner.
            match manager.register(hotkey) {
                Ok(()) => self.held.push(hotkey),
                Err(error) => tracing::debug!(?key, "screenshot card key not held: {error}"),
            }
        }
    }

    pub fn release(&mut self) {
        let Some(manager) = &self.manager else {
            self.held.clear();
            return;
        };
        for hotkey in self.held.drain(..) {
            if let Err(error) = manager.unregister(hotkey) {
                tracing::debug!("releasing a screenshot card key: {error}");
            }
        }
    }

    /// Drops the manager too, which on X11 stops its polling thread.
    pub fn shut_down(&mut self) {
        self.release();
        self.manager = None;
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
            assert!(!key.chips().is_empty());
        }
    }

    #[test]
    fn released_keys_are_no_longer_owned() {
        let mut keys = HoverKeys::default();
        assert!(!keys.owns(Key::Copy.hotkey().id()));
        keys.release();
        assert!(!keys.is_held());
    }
}
