//! The URL scheme API switch (Settings › General › Automation) and its
//! first-use prompt. Another app can drive Cap through `cap-desktop://`
//! links; the first link asks whether other apps may control Cap, and
//! "Don't Allow" turns the API off until the switch is turned back on. Every
//! install is asked once, existing ones too. Sign-in callbacks are not
//! actions and never reach this gate.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};

use crate::i18n::tr;
use crate::store::{self, GENERAL_SETTINGS};

const ALLOW_KEY: &str = "allowUrlSchemeApi";
const ASKED_KEY: &str = "didAskAboutUrlSchemeApi";

/// A denial holds for the rest of the session even if saving it failed, so
/// a failed write can never leave the API open.
static DENIED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Run,
    Ask,
    Drop,
}

pub fn gate(allowed: bool, asked: bool) -> Gate {
    match (allowed, asked) {
        (false, _) => Gate::Drop,
        (true, false) => Gate::Ask,
        (true, true) => Gate::Run,
    }
}

/// The gate for a stored `general_settings` section. Asked means answered:
/// an answer saves both flags together, so an asked flag with no saved
/// answer (the old pre-allow of test builds) still asks once.
pub fn gate_for(general: &Map<String, Value>) -> Gate {
    let flag = |key: &str| general.get(key).and_then(Value::as_bool);
    let allowed = flag(ALLOW_KEY).unwrap_or(true);
    let answered = flag(ASKED_KEY) == Some(true) && flag(ALLOW_KEY).is_some();
    gate(allowed, answered)
}

pub fn allowed() -> bool {
    !DENIED.load(Ordering::Acquire)
        && store::store_section(GENERAL_SETTINGS)
            .get(ALLOW_KEY)
            .and_then(Value::as_bool)
            .unwrap_or(true)
}

pub fn current_gate() -> Gate {
    if DENIED.load(Ordering::Acquire) {
        return Gate::Drop;
    }
    gate_for(&store::store_section(GENERAL_SETTINGS))
}

pub fn set_allowed(on: bool) -> bool {
    DENIED.store(!on, Ordering::Release);
    store::set_store_setting(GENERAL_SETTINGS, ALLOW_KEY, Value::Bool(on))
}

/// Both flags go in one store write: a half-saved answer must never read
/// back as "asked, still allowed".
pub fn remember_answer(allow: bool) {
    if !allow {
        DENIED.store(true, Ordering::Release);
    }
    let saved = store::update_store_section(GENERAL_SETTINGS, |section| {
        section.insert(ASKED_KEY.to_string(), Value::Bool(true));
        section.insert(ALLOW_KEY.to_string(), Value::Bool(allow));
        true
    });
    if !saved {
        tracing::warn!("saving the URL scheme API answer failed");
    }
}

/// Only an explicit "Allow" allows; closing the prompt or a dialog
/// failure is a denial. Modal, so it runs from a task with no borrow held.
pub fn ask(command: &str) -> bool {
    crate::platform::activate_app();
    explicitly_allowed(&tr::url_api::prompt::message(command))
}

/// "Don't Allow" is the default (first) button, as in the reference; the
/// critical style draws the caution icon with Cap's badge.
#[cfg(target_os = "macos")]
fn explicitly_allowed(message: &str) -> bool {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    /// `NSAlertStyleCritical`, an `NSUInteger`.
    const CRITICAL: usize = 2;
    /// `NSAlertSecondButtonReturn`: "Allow".
    const SECOND: isize = 1001;

    unsafe {
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let title = NSString::from_str(tr::url_api::prompt::title());
        let message = NSString::from_str(message);
        let _: () = msg_send![&*alert, setMessageText: &*title];
        let _: () = msg_send![&*alert, setInformativeText: &*message];
        let _: () = msg_send![&*alert, setAlertStyle: CRITICAL];
        for label in [tr::url_api::prompt::deny(), tr::url_api::prompt::allow()] {
            let _: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(label)];
        }
        let response: isize = msg_send![&*alert, runModal];
        response == SECOND
    }
}

/// Cap's own prompt, above Cap's windows and in the foreground, with
/// "Don't Allow" as the default button.
#[cfg(target_os = "windows")]
fn explicitly_allowed(message: &str) -> bool {
    crate::platform::url_scheme_prompt(
        tr::url_api::prompt::title(),
        message,
        tr::url_api::prompt::allow(),
        tr::url_api::prompt::deny(),
    )
}

/// Cap's own dialog window even where zenity is installed: zenity's question
/// makes the accept button the default, Cap's dialog makes "Don't Allow" the
/// default and fills it. `confirm_dialog` is only the fallback when that window cannot
/// open; it is true only for its accept button.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn explicitly_allowed(message: &str) -> bool {
    let request = crate::linux_dialog::Request {
        title: tr::url_api::prompt::title().to_string(),
        message: message.to_string(),
        accept: tr::url_api::prompt::allow().to_string(),
        cancel: Some(tr::url_api::prompt::deny().to_string()),
        cancel_filled: true,
    };
    crate::linux_dialog::show(&request).unwrap_or_else(|| {
        crate::platform::confirm_dialog(
            tr::url_api::prompt::title(),
            message,
            tr::url_api::prompt::allow(),
            tr::url_api::prompt::deny(),
            true,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// Fresh, onboarded and started installs alike are asked at their
    /// first link.
    #[test]
    fn every_install_is_asked_once() {
        for (name, general, _) in store::install_profiles() {
            assert_eq!(gate_for(&general), Gate::Ask, "{name}");
            let mut answered = general.clone();
            answered.insert(ASKED_KEY.into(), Value::Bool(true));
            answered.insert(ALLOW_KEY.into(), Value::Bool(true));
            assert_eq!(gate_for(&answered), Gate::Run, "{name} after Allow");
            answered.insert(ALLOW_KEY.into(), Value::Bool(false));
            assert_eq!(gate_for(&answered), Gate::Drop, "{name} after Don't Allow");
        }
    }

    /// Test builds pre-allowed existing installs by saving only the asked
    /// flag; those installs are asked once too.
    #[test]
    fn the_old_pre_allow_still_asks() {
        let general = section(serde_json::json!({
            "hasCompletedStartup": true,
            "hasCompletedOnboarding": true,
            "didAskAboutUrlSchemeApi": true,
            "urlSchemeApiSeeded": true
        }));
        assert_eq!(gate_for(&general), Gate::Ask);
    }

    #[test]
    fn the_switch_turned_off_drops_every_link() {
        let general = section(serde_json::json!({ "allowUrlSchemeApi": false }));
        assert_eq!(gate_for(&general), Gate::Drop);
    }

    #[test]
    fn the_first_command_is_asked_about_and_off_drops_everything() {
        assert_eq!(gate(true, false), Gate::Ask);
        assert_eq!(gate(true, true), Gate::Run);
        assert_eq!(gate(false, false), Gate::Drop);
        assert_eq!(gate(false, true), Gate::Drop);
    }
}
