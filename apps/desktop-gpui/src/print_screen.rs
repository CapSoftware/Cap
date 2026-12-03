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

/// Windows Settings › Accessibility › Keyboard, where the switch lives.
pub const KEYBOARD_SETTINGS_URL: &str = "ms-settings:easeofaccess-keyboard";

/// Windows 11's first build; from there the switch defaults to on.
const FIRST_DEFAULT_ON_BUILD: u32 = 22000;

/// What Capture Area is bound to once Cap has the key: Print Screen alone.
pub fn hotkey() -> Hotkey {
    Hotkey {
        code: "PrintScreen".into(),
        meta: false,
        ctrl: false,
        alt: false,
        shift: false,
    }
}

/// Whether Windows answers Print Screen itself: the per-user value when it
/// has been set, otherwise the default of the running build.
pub fn system_owns_key(value: Option<u32>, build: Option<u32>) -> bool {
    match value {
        Some(value) => value != 0,
        None => build.is_some_and(|build| build >= FIRST_DEFAULT_ON_BUILD),
    }
}

/// Asks, turns the Windows switch off, and binds Print Screen to Capture
/// Area. Ends when the flow is over.
pub fn run(cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        // The dialog runs its own modal loop: keep it out of any gpui borrow.
        if !ask() {
            tracing::info!("print screen takeover declined");
            return;
        }
        match imp::release_key() {
            Ok(()) => {
                cx.update(take_key);
                tracing::info!(
                    owned_after = imp::system_owns_key_now(),
                    "print screen takeover done"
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

fn take_key(cx: &mut App) {
    let mut bindings = crate::store::hotkeys_raw();
    crate::screenshot_shortcuts::assign(&mut bindings, ShotAction::Area, &hotkey());
    crate::screenshot_shortcuts::save(&bindings, cx);
}

/// `CAP_GPUI_AUTO_PRINT_SCREEN=accept|decline` (debug builds): runs the flow
/// at launch with that answer, for the end-to-end run.
#[cfg(debug_assertions)]
pub fn demo_from_env(cx: &mut App) {
    if SUPPORTED && std::env::var_os("CAP_GPUI_AUTO_PRINT_SCREEN").is_some() {
        tracing::info!(owned_before = imp::system_owns_key_now(), "print screen takeover from env");
        run(cx).detach();
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
        RegSetKeyValueW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    const KEYBOARD: &str = r"Control Panel\Keyboard";
    const VALUE: &str = "PrintScreenKeyForSnippingEnabled";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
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
        let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end]).trim().parse().ok()
    }

    pub fn system_owns_key_now() -> bool {
        super::system_owns_key(read_value(), build())
    }

    /// Turns the switch off for this user, as its Settings page does, and
    /// tells running apps the keyboard settings changed.
    pub fn release_key() -> Result<(), String> {
        let (key, name) = (wide(KEYBOARD), wide(VALUE));
        let off = 0u32;
        // SAFETY: writes one DWORD under the current user's keyboard key.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_DWORD,
                (&off as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("writing the keyboard setting failed ({status})"));
        }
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
        if read_value() == Some(0) {
            Ok(())
        } else {
            Err("the keyboard setting did not change".into())
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn system_owns_key_now() -> bool {
        false
    }

    pub fn release_key() -> Result<(), String> {
        Err("Print Screen belongs to the system here".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
