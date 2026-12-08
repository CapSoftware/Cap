//! The card's keys on Wayland. A Wayland app gets no key presses while
//! another app has the keyboard, so the shortcuts the card holds on hover
//! (see [`super::hover_keys`]) never reach it there. Once the person clicks
//! a card, its window has the keyboard and the same keys arrive as ordinary
//! presses: they act on the card under the pointer, as the held keys do
//! elsewhere. Ctrl+W stays the close key of other apps and is never a card
//! key on Linux.

use gpui::{Context, Entity, KeyDownEvent, Keystroke, Window};

use super::{Key, Stack, view::CardView};

/// Whether the card window takes its keys itself: on Wayland, where the
/// held keys cannot reach it.
pub(super) fn active() -> bool {
    static ACTIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ACTIVE.get_or_init(cap_recording::screenshot::uses_wayland_portal)
}

/// The card key a press stands for, as [`Key::hotkey`] defines them: Ctrl
/// with C, S, E or U, Ctrl+Alt+U, and Space alone. Never Close: Ctrl+W
/// stays the close key of the app being typed in.
fn key_for(keystroke: &Keystroke) -> Option<Key> {
    let modifiers = keystroke.modifiers;
    if modifiers.shift || modifiers.platform || modifiers.function {
        return None;
    }
    Some(match (modifiers.control, modifiers.alt, keystroke.key.as_str()) {
        (true, false, "c") => Key::Copy,
        (true, false, "s") => Key::Save,
        (true, false, "e") => Key::Annotate,
        (true, false, "u") => Key::Upload,
        (true, true, "u") => Key::LinkOptions,
        (false, false, "space") => Key::QuickLook,
        _ => return None,
    })
}

/// Esc or Space alone: they close the preview from its own window.
pub(super) fn closes_preview(keystroke: &Keystroke) -> bool {
    !keystroke.modifiers.modified() && matches!(keystroke.key.as_str(), "escape" | "space")
}

/// A key went down in the focused card window. Esc closes an open preview,
/// after Recent takes it; a card key acts once per press on the card under
/// the pointer, the way `super::hotkey_event` does for a held key; any
/// other key is left alone.
pub(super) fn key_down(
    view: &mut CardView,
    model: Entity<Stack>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<CardView>,
) {
    if event.keystroke.key == "escape"
        && !event.keystroke.modifiers.modified()
        && model.read(cx).preview.is_some()
    {
        cx.stop_propagation();
        if !event.is_held && !crate::capture_history::escape(cx) {
            model.update(cx, |stack, cx| stack.close_preview(cx));
        }
        return;
    }
    let Some(key) = key_for(&event.keystroke) else {
        return;
    };
    cx.stop_propagation();
    if event.is_held {
        return;
    }
    let Some(card) = model.read(cx).hovered else {
        return;
    };
    if !model.update(cx, |stack, cx| stack.card_key_down(key, cx)) {
        return;
    }
    tracing::info!(?key, "screenshot card key in the focused card");
    match key {
        Key::Save => view.save(card, false, window, cx),
        Key::LinkOptions => view.link_options(card, window, cx),
        key => model.update(cx, |stack, cx| stack.key(card, key, cx)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keys: &str) -> Option<Key> {
        key_for(&Keystroke::parse(keys).unwrap())
    }

    #[test]
    fn each_card_key_is_the_combo_its_tooltip_shows() {
        for key in Key::ALL.into_iter().filter(|key| *key != Key::Close) {
            let combo = key
                .chips()
                .iter()
                .map(|chip| chip.to_lowercase())
                .collect::<Vec<_>>()
                .join("-");
            assert_eq!(press(&combo), Some(key), "{combo}");
        }
    }

    #[test]
    fn only_space_or_esc_alone_close_the_preview() {
        for combo in ["space", "escape"] {
            assert!(closes_preview(&Keystroke::parse(combo).unwrap()), "{combo}");
        }
        for combo in ["shift-space", "ctrl-space", "ctrl-escape", "alt-escape", "c", "enter"] {
            assert!(!closes_preview(&Keystroke::parse(combo).unwrap()), "{combo}");
        }
    }

    #[test]
    fn ctrl_w_is_never_a_card_key() {
        assert_eq!(press("ctrl-w"), None);
        assert_eq!(press("w"), None);
    }

    #[test]
    fn other_modifiers_make_it_another_shortcut() {
        for combo in [
            "c",
            "ctrl-shift-c",
            "ctrl-alt-c",
            "super-c",
            "ctrl-super-s",
            "alt-u",
            "ctrl-shift-u",
            "shift-space",
            "ctrl-space",
            "alt-space",
            "ctrl-x",
            "enter",
            "escape",
        ] {
            assert_eq!(press(combo), None, "{combo}");
        }
    }
}
