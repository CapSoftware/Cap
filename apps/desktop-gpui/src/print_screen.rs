//! Print Screen for Cap on Windows. Windows hands the key to its own screen
//! capture ("Use the Print screen key to open screen capture", a per-user
//! setting that is on by default in Windows 11), so a global binding of
//! Print Screen never fires while that is on. Settings › Shortcuts offers to
//! turn it off and bind Print Screen to Capture Area. Nothing changes until
//! the user accepts, and declining leaves both the setting and Cap's
//! shortcuts as they were.

use gpui::{App, Task};

use crate::{i18n::tr, screenshot_entry::ShotAction, store::Hotkey};

pub const SUPPORTED: bool = cfg!(windows);

pub const KEYBOARD_SETTINGS_URL: &str = "ms-settings:easeofaccess-keyboard";

/// Windows 11's first build; the switch defaults to on from there.
const FIRST_DEFAULT_ON_BUILD: u32 = 22000;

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
        if let Err(error) = imp::restore_default() {
            tracing::warn!(%error, "print screen given back, but the Windows setting did not change");
            let open = crate::platform::confirm_dialog(
                tr::print_screen::give_back_settings_title(),
                tr::print_screen::give_back_settings_message(),
                tr::print_screen::open_settings(),
                tr::print_screen::cancel(),
                true,
            );
            if open {
                cx.update(|cx| cx.open_url(KEYBOARD_SETTINGS_URL));
            }
            return;
        }
        tracing::info!(
            owned_after = imp::system_owns_key_now(),
            "print screen given back to windows"
        );
    })
}

pub fn system_owns_key(value: Option<u32>, build: Option<u32>) -> bool {
    match value {
        Some(value) => value != 0,
        None => build.is_some_and(|build| build >= FIRST_DEFAULT_ON_BUILD),
    }
}

pub fn run(cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        // The dialog runs its own modal loop: keep it out of any gpui borrow.
        if !ask() {
            tracing::info!("print screen takeover declined");
            return;
        }
        let switch_before = imp::switch_value();
        match imp::release_key() {
            Ok(()) => {
                if cx.update(take_key) {
                    tracing::info!(
                        owned_after = imp::system_owns_key_now(),
                        "print screen takeover done"
                    );
                    let choice = crate::login_item::take_choice();
                    cx.update(|cx| crate::login_item::after_keys(choice, cx));
                    return;
                }
                // Another app holds Print Screen: leave Windows and Cap's
                // shortcuts exactly as they were.
                imp::restore_switch(switch_before);
                tracing::warn!("print screen is registered by another app; takeover undone");
                crate::platform::alert_dialog(
                    tr::print_screen::in_use_title(),
                    tr::print_screen::in_use_message(),
                );
            }
            Err(error) => {
                tracing::warn!(%error, "print screen takeover could not change the Windows setting");
                let open = crate::platform::confirm_dialog(
                    tr::print_screen::failed_title(),
                    tr::print_screen::failed_message(),
                    tr::print_screen::open_settings(),
                    tr::print_screen::cancel(),
                    true,
                );
                if open {
                    cx.update(|cx| cx.open_url(KEYBOARD_SETTINGS_URL));
                }
            }
        }
    })
}

fn ask() -> bool {
    #[cfg(debug_assertions)]
    if let Ok(answer) = std::env::var("CAP_GPUI_AUTO_PRINT_SCREEN") {
        return answer == "accept";
    }
    crate::platform::confirm_dialog(
        tr::print_screen::title(),
        tr::print_screen::message(),
        tr::print_screen::accept(),
        tr::print_screen::cancel(),
        false,
    )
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
            tracing::info!(
                owned_before = imp::system_owns_key_now(),
                "print screen takeover from env"
            );
            cx.update(run).await;
        })
        .detach();
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    const KEYBOARD: &str = r"Control Panel\Keyboard";
    const VALUE: &str = "PrintScreenKeyForSnippingEnabled";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    pub fn switch_value() -> Option<u32> {
        read_value()
    }

    fn read_value() -> Option<u32> {
        let (key, name) = (wide(KEYBOARD), wide(VALUE));
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: a DWORD read into `value`, `size` bytes long.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        (status == ERROR_SUCCESS).then_some(value)
    }

    fn build() -> Option<u32> {
        let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let name = wide("CurrentBuildNumber");
        let mut buffer = [0u16; 32];
        let mut size = std::mem::size_of_val(&buffer) as u32;
        // SAFETY: a string read into `buffer`, `size` bytes long.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end]).trim().parse().ok()
    }

    pub fn system_owns_key_now() -> bool {
        super::system_owns_key(read_value(), build())
    }

    pub fn release_key() -> Result<(), String> {
        write_value(Some(0))?;
        if read_value() == Some(0) {
            Ok(())
        } else {
            Err("the keyboard setting did not change".into())
        }
    }

    pub fn restore_switch(previous: Option<u32>) {
        if let Err(error) = write_value(previous) {
            tracing::warn!(%error, "restoring the Print Screen switch failed");
        }
    }

    pub fn restore_default() -> Result<(), String> {
        write_value(None)
    }

    /// `None` removes the value, which puts the switch back on its default.
    fn write_value(value: Option<u32>) -> Result<(), String> {
        let (key, name) = (wide(KEYBOARD), wide(VALUE));
        let Some(value) = value else {
            // SAFETY: deletes one value under the current user's keyboard key.
            let status =
                unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
            broadcast();
            return (status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND)
                .then_some(())
                .ok_or_else(|| format!("removing the keyboard setting failed ({status})"));
        };
        // SAFETY: writes one DWORD under the current user's keyboard key.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_DWORD,
                (&value as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("writing the keyboard setting failed ({status})"));
        }
        broadcast();
        Ok(())
    }

    fn broadcast() {
        let area = wide("Keyboard");
        let mut result = 0usize;
        // SAFETY: a broadcast with a string that outlives the call.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                area.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                1000,
                &mut result,
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn system_owns_key_now() -> bool {
        false
    }

    pub fn switch_value() -> Option<u32> {
        None
    }

    pub fn restore_switch(_previous: Option<u32>) {}

    pub fn restore_default() -> Result<(), String> {
        Ok(())
    }

    pub fn release_key() -> Result<(), String> {
        Err("Print Screen belongs to the system here".into())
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
    fn a_set_value_decides() {
        assert!(system_owns_key(Some(1), Some(19045)));
        assert!(!system_owns_key(Some(0), Some(26100)));
    }

    #[test]
    fn an_unset_value_follows_the_build_default() {
        assert!(system_owns_key(None, Some(22631)));
        assert!(!system_owns_key(None, Some(19045)));
        assert!(!system_owns_key(None, Some(20348)));
        assert!(!system_owns_key(None, None));
    }

    #[test]
    fn print_screen_alone_is_a_key_global_hotkeys_can_register() {
        use std::str::FromStr;
        let key = hotkey();
        assert!(!(key.meta || key.ctrl || key.alt || key.shift));
        assert!(global_hotkey::hotkey::Code::from_str(&key.code).is_ok());
    }
}
