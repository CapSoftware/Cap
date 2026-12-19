//! A registry write and WM_SETTINGCHANGE can leave the Snipping Tool active
//! even after RegisterHotKey succeeds. Windows must release Print Screen in
//! Keyboard settings before Cap registers it.

use gpui::{App, Task};

use crate::{i18n::tr, screenshot_entry::ShotAction, store::Hotkey};

pub const SUPPORTED: bool = cfg!(windows);

pub const KEYBOARD_SETTINGS_URL: &str = "ms-settings:easeofaccess-keyboard";

pub fn hotkey() -> Hotkey {
    Hotkey {
        code: "PrintScreen".into(),
        meta: false,
        ctrl: false,
        alt: false,
        shift: false,
    }
}

pub fn holds_key(bindings: &serde_json::Map<String, serde_json::Value>) -> bool {
    bindings
        .get(ShotAction::Area.store_key())
        .and_then(crate::store::hotkey_from_value)
        == Some(hotkey())
}

pub fn release_binding(bindings: &mut serde_json::Map<String, serde_json::Value>) -> bool {
    let before = bindings.len();
    bindings.retain(|_, value| crate::store::hotkey_from_value(value) != Some(hotkey()));
    bindings.len() != before
}

pub fn give_back(cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        // The dialog runs its own modal loop: keep it out of any gpui borrow.
        if !crate::platform::confirm_dialog(
            tr::print_screen::give_back_title(),
            tr::print_screen::give_back_message(),
            tr::print_screen::give_back_confirm(),
            tr::print_screen::cancel(),
            false,
        ) {
            return;
        }
        let released = cx.update(|cx| {
            let mut bindings = crate::store::hotkeys_raw();
            !release_binding(&mut bindings) || crate::screenshot_shortcuts::save(&bindings, cx)
        });
        if !released {
            crate::platform::alert_dialog(
                tr::shot_entry::shortcuts::give_back_failed_title(),
                tr::shot_entry::shortcuts::give_back_failed_message(),
            );
            return;
        }
        cx.update(|cx| cx.open_url(KEYBOARD_SETTINGS_URL));
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Takeover {
    OpenSettings,
    Bind,
    Cancel,
}

impl Takeover {
    fn from_response(response: rfd::MessageDialogResult) -> Self {
        match response {
            rfd::MessageDialogResult::Custom(label)
                if label == tr::print_screen::open_settings() =>
            {
                Self::OpenSettings
            }
            rfd::MessageDialogResult::Custom(label) if label == tr::print_screen::accept() => {
                Self::Bind
            }
            _ => Self::Cancel,
        }
    }
}

pub fn run(cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        match ask() {
            Takeover::OpenSettings => {
                cx.update(|cx| cx.open_url(KEYBOARD_SETTINGS_URL));
                return;
            }
            Takeover::Cancel => return,
            Takeover::Bind => {}
        }
        if !cx.update(take_key) {
            tracing::warn!("print screen is registered by another app; takeover undone");
            crate::platform::alert_dialog(
                tr::print_screen::in_use_title(),
                tr::print_screen::in_use_message(),
            );
            return;
        }
        tracing::info!("print screen registered for Screenshot area");
        let choice = crate::login_item::take_choice();
        cx.update(|cx| crate::login_item::after_keys(choice, cx));
    })
}

fn ask() -> Takeover {
    #[cfg(debug_assertions)]
    if let Ok(answer) = std::env::var("CAP_GPUI_AUTO_PRINT_SCREEN") {
        return if answer == "accept" {
            Takeover::Bind
        } else {
            Takeover::Cancel
        };
    }
    let response = rfd::MessageDialog::new()
        .set_title(tr::print_screen::title())
        .set_description(tr::print_screen::message())
        .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
            tr::print_screen::open_settings().to_string(),
            tr::print_screen::accept().to_string(),
            tr::print_screen::cancel().to_string(),
        ))
        .show();
    Takeover::from_response(response)
}

/// False, with the previous bindings back in place, when Print Screen could
/// not be registered.
fn take_key(cx: &mut App) -> bool {
    let before = crate::store::hotkeys_raw();
    let mut bindings = before.clone();
    crate::screenshot_shortcuts::assign(&mut bindings, ShotAction::Area, &hotkey());
    crate::screenshot_shortcuts::save(&bindings, cx);
    // Saving only logs a failed write, so the store is read back: Capture
    // Area must hold Print Screen there and be registered with it.
    let stored = crate::store::hotkeys_raw()
        .get(ShotAction::Area.store_key())
        .and_then(|value| serde_json::from_value::<Hotkey>(value.clone()).ok())
        == Some(hotkey());
    let registered =
        stored && crate::hotkeys::registered_actions(cx).contains(&ShotAction::Area.store_key());
    if !registered {
        crate::screenshot_shortcuts::save(&before, cx);
    }
    registered
}

#[cfg(debug_assertions)]
pub fn demo_from_env(cx: &mut App) {
    if SUPPORTED && std::env::var_os("CAP_GPUI_AUTO_PRINT_SCREEN").is_some() {
        // Waits for the global shortcuts, which start later in launch.
        cx.spawn(async move |cx| {
            while !cx.update(|cx| crate::hotkeys::is_initialized(cx)) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
            cx.update(run).await;
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_screen_counts_only_on_screenshot_area() {
        let key = serde_json::to_value(hotkey()).unwrap();
        let mut bindings = serde_json::Map::new();
        assert!(!holds_key(&bindings));
        bindings.insert(ShotAction::Window.store_key().into(), key.clone());
        assert!(!holds_key(&bindings));
        bindings.insert(ShotAction::Area.store_key().into(), key);
        assert!(holds_key(&bindings));
    }

    #[test]
    fn giving_print_screen_back_unbinds_only_it() {
        let mut bindings = serde_json::Map::new();
        bindings.insert(
            ShotAction::Area.store_key().into(),
            serde_json::to_value(hotkey()).unwrap(),
        );
        let other = Hotkey {
            code: "KeyW".into(),
            meta: false,
            ctrl: true,
            alt: false,
            shift: true,
        };
        bindings.insert(
            ShotAction::Window.store_key().into(),
            serde_json::to_value(&other).unwrap(),
        );
        assert!(release_binding(&mut bindings));
        assert!(!holds_key(&bindings));
        assert_eq!(bindings.len(), 1);
        assert!(!release_binding(&mut bindings));
    }

    #[test]
    fn opening_settings_does_not_confirm_the_binding() {
        use rfd::MessageDialogResult::Custom;
        assert_eq!(
            Takeover::from_response(Custom(tr::print_screen::open_settings().into())),
            Takeover::OpenSettings
        );
        assert_eq!(
            Takeover::from_response(Custom(tr::print_screen::accept().into())),
            Takeover::Bind
        );
    }

    #[test]
    fn dismissing_the_prompt_leaves_shortcuts_alone() {
        use rfd::MessageDialogResult::{Cancel, Custom};
        for response in [
            Cancel,
            Custom(tr::print_screen::cancel().into()),
            Custom(String::new()),
        ] {
            assert_eq!(Takeover::from_response(response), Takeover::Cancel);
        }
    }

    #[test]
    fn print_screen_alone_is_a_key_global_hotkeys_can_register() {
        use std::str::FromStr;
        let key = hotkey();
        assert!(!(key.meta || key.ctrl || key.alt || key.shift));
        assert!(global_hotkey::hotkey::Code::from_str(&key.code).is_ok());
    }
}
