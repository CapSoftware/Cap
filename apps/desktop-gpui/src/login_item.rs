//! "Open Cap at login": the system's own login item for Cap, so global
//! shortcuts work right after a restart. macOS uses `SMAppService` (13 and
//! later), Windows the current user's `Run` key, and Linux an XDG autostart
//! entry. The system is the only record: nothing is stored in Cap's settings,
//! so a change made in System Settings or Task Manager shows up here as is.
//! Nothing turns it on without the person choosing it.

use std::sync::Mutex;

use gpui::App;

use crate::i18n::tr;

/// Windows and Linux launches started by the login item carry this, so Cap
/// starts in the background instead of opening its window.
pub const LOGIN_ARG: &str = "--login";

/// Whether this system can run Cap at login.
pub fn supported() -> bool {
    imp::supported()
}

/// Whether Cap opens at login right now.
pub fn enabled() -> bool {
    imp::enabled()
}

/// Turn the login item on or off.
pub fn set(on: bool) -> Result<(), String> {
    let result = imp::set(on);
    match &result {
        Ok(()) => tracing::info!(on, "open at login changed"),
        Err(error) => tracing::warn!(on, %error, "open at login could not be changed"),
    }
    result
}

/// Whether this launch came from the login item.
pub fn launched_at_login() -> bool {
    imp::launched_at_login()
}

/// The "Also open Cap at login" box on a setup card, while the card is up:
/// `None` when no card showed it. Read once when the keys are taken.
static CHOICE: Mutex<Option<bool>> = Mutex::new(None);

/// Whether a setup card should show the box: the system has a login item and
/// Cap is not on it yet.
pub fn offer_box() -> bool {
    supported() && !enabled()
}

/// A setup card showed the box: unticked unless the person ticked it.
pub fn show_choice() {
    if let Ok(mut choice) = CHOICE.lock() {
        choice.get_or_insert(false);
    }
}

/// The box's current state, unticked by default.
pub fn choice() -> bool {
    CHOICE.lock().is_ok_and(|choice| *choice == Some(true))
}

pub fn set_choice(on: bool) {
    if let Ok(mut choice) = CHOICE.lock() {
        *choice = Some(on);
    }
}

/// The box's answer, cleared for the next flow.
pub fn take_choice() -> Option<bool> {
    CHOICE.lock().ok().and_then(|mut choice| choice.take())
}

/// Cap just took the system screenshot keys, which only work while Cap is
/// running. With the box shown, its answer decides; a flow with no card
/// (Print Screen from Settings) asks once instead. Nothing turns on without
/// the person choosing it.
pub fn after_keys(choice: Option<bool>, cx: &mut App) {
    match choice {
        Some(true) => turn_on(cx),
        Some(false) => {}
        None => offer_after_keys(cx),
    }
}

fn offer_after_keys(cx: &mut App) {
    if !offer_box() {
        return;
    }
    cx.spawn(async move |cx| {
        // The dialog runs its own modal loop: keep it out of any gpui borrow.
        let accepted = crate::platform::confirm_dialog(
            tr::login_item::offer_title(),
            tr::login_item::offer_message(),
            tr::login_item::offer_accept(),
            tr::login_item::offer_cancel(),
            false,
        );
        if accepted {
            cx.update(turn_on);
        }
    })
    .detach();
}

fn turn_on(cx: &mut App) {
    if !offer_box() {
        return;
    }
    let failed = set(true).is_err();
    if let Some(settings) = cx.global::<crate::app_windows::AppWindows>().settings {
        settings
            .update(cx, |view, _, cx| {
                view.open_at_login = enabled();
                cx.notify();
            })
            .ok();
    }
    cx.refresh_windows();
    if failed {
        cx.spawn(async move |_| {
            crate::platform::alert_dialog(
                tr::login_item::failed_title(),
                tr::login_item::failed_message(),
            );
        })
        .detach();
    }
}

/// `--login` on the command line, for the Windows and Linux login items.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn has_login_arg(arguments: impl IntoIterator<Item = String>) -> bool {
    arguments.into_iter().any(|argument| argument == LOGIN_ARG)
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    /// `SMAppServiceStatusEnabled`.
    const STATUS_ENABLED: isize = 1;
    /// `SMAppServiceStatusRequiresApproval`: registered, but switched off
    /// under System Settings › General › Login Items.
    const STATUS_REQUIRES_APPROVAL: isize = 2;

    fn main_app_service() -> Option<Retained<AnyObject>> {
        // Missing before macOS 13.
        let class = AnyClass::get(c"SMAppService")?;
        // SAFETY: `+[SMAppService mainAppService]` returns the shared,
        // autoreleased service for this app (macOS 13 and later).
        unsafe { msg_send![class, mainAppService] }
    }

    fn status() -> Option<isize> {
        let service = main_app_service()?;
        // SAFETY: `status` is an `NSInteger` property.
        Some(unsafe { msg_send![&*service, status] })
    }

    pub fn supported() -> bool {
        main_app_service().is_some()
    }

    pub fn enabled() -> bool {
        status() == Some(STATUS_ENABLED)
    }

    pub fn set(on: bool) -> Result<(), String> {
        let service = main_app_service().ok_or("login items need macOS 13 or later")?;
        let mut error: *mut AnyObject = std::ptr::null_mut();
        // SAFETY: both selectors take an `NSError **` out-parameter and return
        // `BOOL`; `error` stays null on success.
        let done: bool = unsafe {
            if on {
                msg_send![&*service, registerAndReturnError: &mut error]
            } else {
                msg_send![&*service, unregisterAndReturnError: &mut error]
            }
        };
        if done || (on && status() == Some(STATUS_ENABLED)) {
            return Ok(());
        }
        if on && status() == Some(STATUS_REQUIRES_APPROVAL) {
            return Err("switched off in System Settings, Login Items".into());
        }
        let message = if error.is_null() {
            String::from("unknown error")
        } else {
            // SAFETY: a non-null `NSError`; `localizedDescription` is an
            // `NSString`.
            unsafe {
                let text: *mut objc2_foundation::NSString =
                    msg_send![&*error, localizedDescription];
                text.as_ref()
                    .map(|text| text.to_string())
                    .unwrap_or_default()
            }
        };
        Err(message)
    }

    /// `keyAEPropData` on the launch's open-application event is
    /// `keyAELaunchedAsLogInItem` when the login item started Cap. Only
    /// meaningful while that event is current, which is during launch.
    pub fn launched_at_login() -> bool {
        const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
        const LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");
        let Some(class) = AnyClass::get(c"NSAppleEventManager") else {
            return false;
        };
        // SAFETY: plain Foundation getters; every object is checked for nil
        // before the next message.
        unsafe {
            let manager: *mut AnyObject = msg_send![class, sharedAppleEventManager];
            let Some(manager) = manager.as_ref() else {
                return false;
            };
            let event: *mut AnyObject = msg_send![manager, currentAppleEvent];
            let Some(event) = event.as_ref() else {
                return false;
            };
            let data: *mut AnyObject =
                msg_send![event, paramDescriptorForKeyword: KEY_AE_PROP_DATA];
            let Some(data) = data.as_ref() else {
                return false;
            };
            let value: u32 = msg_send![data, enumCodeValue];
            value == LAUNCHED_AS_LOGIN_ITEM
        }
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
        RegGetValueW, RegSetKeyValueW,
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// Task Manager's Startup tab records its on/off switch here.
    const APPROVED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const NAME: &str = "Cap";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn command() -> Result<String, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        Ok(super::run_command(&exe.to_string_lossy()))
    }

    fn read_run_value() -> Option<String> {
        let (key, name) = (wide(RUN), wide(NAME));
        let mut buffer = vec![0u16; 1024];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: a string read into `buffer`, `size` bytes long.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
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
        Some(String::from_utf16_lossy(&buffer[..end]))
    }

    /// Task Manager's switch: the first byte is odd while it is off.
    fn switched_off_in_task_manager() -> bool {
        let (key, name) = (wide(APPROVED), wide(NAME));
        let mut value = [0u8; 12];
        let mut size = value.len() as u32;
        // SAFETY: a binary read into `value`, `size` bytes long.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_BINARY,
                std::ptr::null_mut(),
                value.as_mut_ptr().cast(),
                &mut size,
            )
        };
        status == ERROR_SUCCESS && size > 0 && value[0] & 1 == 1
    }

    fn delete(key: &str) -> Result<(), String> {
        let (key, name) = (wide(key), wide(NAME));
        // SAFETY: deletes one value under the current user's key.
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("removing the login item failed ({status})"))
        }
    }

    pub fn supported() -> bool {
        true
    }

    pub fn enabled() -> bool {
        let Ok(command) = command() else {
            return false;
        };
        read_run_value().is_some_and(|value| value.eq_ignore_ascii_case(&command))
            && !switched_off_in_task_manager()
    }

    pub fn set(on: bool) -> Result<(), String> {
        if !on {
            return delete(RUN);
        }
        let command = wide(&command()?);
        let (key, name) = (wide(RUN), wide(NAME));
        // SAFETY: writes one string, `command.len() * 2` bytes with its NUL,
        // under the current user's Run key.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("writing the login item failed ({status})"));
        }
        // Turning it on here also clears an "off" left in Task Manager, so
        // the switch means what it says.
        delete(APPROVED)
    }

    pub fn launched_at_login() -> bool {
        super::has_login_arg(std::env::args().skip(1))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::PathBuf;

    fn entry_path() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| dirs::home_dir().map(|home| home.join(".config")))?;
        Some(
            config
                .join("autostart")
                .join(format!("{}.desktop", crate::app_windows::app_id())),
        )
    }

    /// The AppImage file when Cap runs from one, else the binary.
    fn program() -> Option<String> {
        std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
            .map(|path| path.to_string_lossy().into_owned())
    }

    pub fn supported() -> bool {
        // A Flatpak sandbox has its own config folder, which the desktop's
        // autostart never reads.
        std::env::var_os("FLATPAK_ID").is_none() && entry_path().is_some() && program().is_some()
    }

    pub fn enabled() -> bool {
        entry_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .is_some_and(|entry| super::autostart_entry_is_on(&entry))
    }

    pub fn set(on: bool) -> Result<(), String> {
        let path = entry_path().ok_or("no config folder")?;
        if !on {
            return match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.to_string()),
            };
        }
        let program = program().ok_or("no program path")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        std::fs::write(&path, super::autostart_entry(&program)).map_err(|error| error.to_string())
    }

    pub fn launched_at_login() -> bool {
        super::has_login_arg(std::env::args().skip(1))
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod imp {
    pub fn supported() -> bool {
        false
    }
    pub fn enabled() -> bool {
        false
    }
    pub fn set(_on: bool) -> Result<(), String> {
        Err("not supported here".into())
    }
    pub fn launched_at_login() -> bool {
        false
    }
}

/// The Windows `Run` value: the quoted program and `--login`.
#[cfg_attr(not(windows), allow(dead_code))]
fn run_command(program: &str) -> String {
    format!("\"{program}\" {LOGIN_ARG}")
}

/// One `Exec` argument, quoted the way the Desktop Entry spec asks.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn desktop_exec_quote(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 2);
    quoted.push('"');
    for character in argument.chars() {
        if matches!(character, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    // `%` starts a field code anywhere in `Exec`, quoted or not.
    quoted.replace('%', "%%")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn autostart_entry(program: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Cap\nExec={} {LOGIN_ARG}\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
        desktop_exec_quote(program)
    )
}

/// An entry the desktop runs: not hidden, and not switched off by GNOME's
/// own key.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn autostart_entry_is_on(entry: &str) -> bool {
    !entry.lines().map(str::trim).any(|line| {
        line.eq_ignore_ascii_case("Hidden=true")
            || line.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_starts_unticked_and_is_read_once() {
        assert_eq!(take_choice(), None);
        show_choice();
        assert!(!choice());
        set_choice(true);
        show_choice();
        assert!(choice(), "showing the box again keeps a tick");
        assert_eq!(take_choice(), Some(true));
        assert_eq!(take_choice(), None);
        assert!(!choice());
    }

    #[test]
    fn only_the_exact_login_flag_counts() {
        assert!(has_login_arg(["--login".to_string()]));
        assert!(!has_login_arg(["--login=1".to_string()]));
        assert!(!has_login_arg(["cap-desktop://login".to_string()]));
        assert!(!has_login_arg(Vec::<String>::new()));
    }

    #[test]
    fn the_run_value_quotes_paths_with_spaces() {
        assert_eq!(
            run_command(r"C:\Program Files\Cap\Cap.exe"),
            r#""C:\Program Files\Cap\Cap.exe" --login"#
        );
    }

    #[test]
    fn exec_arguments_are_quoted_and_escaped() {
        assert_eq!(desktop_exec_quote("/opt/Cap/cap"), r#""/opt/Cap/cap""#);
        assert_eq!(
            desktop_exec_quote(r#"/home/a b/$x"y`z\w%u"#),
            r#""/home/a b/\$x\"y\`z\\w%%u""#
        );
    }

    #[test]
    fn the_autostart_entry_runs_cap_in_the_background() {
        let entry = autostart_entry("/home/me/Cap.AppImage");
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=\"/home/me/Cap.AppImage\" --login\n"));
        assert!(autostart_entry_is_on(&entry));
    }

    #[test]
    fn a_hidden_or_switched_off_entry_is_off() {
        let entry = autostart_entry("/usr/bin/cap");
        assert!(!autostart_entry_is_on(&format!("{entry}Hidden=true\n")));
        assert!(!autostart_entry_is_on(&entry.replace(
            "X-GNOME-Autostart-enabled=true",
            "X-GNOME-Autostart-enabled=false"
        )));
    }
}
