//! The URL scheme API switch (Settings › General › API) and its first-use
//! prompt. Another app can drive Cap through `cap-desktop://action` URLs; the
//! first such command asks whether external apps may control Cap, and
//! "Don't Allow" turns the API off until the switch is turned back on.
//! Sign-in callbacks are not actions and never reach this gate.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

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

fn flag(key: &str) -> Option<bool> {
    store::store_section(GENERAL_SETTINGS)
        .get(key)
        .and_then(Value::as_bool)
}

pub fn allowed() -> bool {
    !DENIED.load(Ordering::Acquire) && flag(ALLOW_KEY).unwrap_or(true)
}

pub fn current_gate() -> Gate {
    gate(allowed(), flag(ASKED_KEY).unwrap_or(false))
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

/// Only an explicit "Launch & Allow" allows; closing the prompt or a dialog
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
    /// `NSAlertSecondButtonReturn`: "Launch & Allow".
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

/// `confirm_dialog` is true only for its accept button, so "Launch & Allow"
/// is that button here and every other outcome denies.
#[cfg(not(target_os = "macos"))]
fn explicitly_allowed(message: &str) -> bool {
    crate::platform::confirm_dialog(
        tr::url_api::prompt::title(),
        message,
        tr::url_api::prompt::allow(),
        tr::url_api::prompt::deny(),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_command_is_asked_about_and_off_drops_everything() {
        assert_eq!(gate(true, false), Gate::Ask);
        assert_eq!(gate(true, true), Gate::Run);
        assert_eq!(gate(false, false), Gate::Drop);
        assert_eq!(gate(false, true), Gate::Drop);
    }
}
