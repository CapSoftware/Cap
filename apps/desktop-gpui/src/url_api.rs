//! The URL scheme API switch (Settings › General › API) and its first-use
//! prompt. Another app can drive Cap through `cap-desktop://action` URLs; the
//! first such command asks whether external apps may control Cap, and
//! "Don't Allow" turns the API off until the switch is turned back on.
//! Installs that used Cap before this switch existed count as already
//! allowed, so their scripts and integrations keep working; only new installs
//! are asked. Sign-in callbacks are not actions and never reach this gate.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};

use crate::i18n::tr;
use crate::store::{self, GENERAL_SETTINGS};

const ALLOW_KEY: &str = "allowUrlSchemeApi";
const ASKED_KEY: &str = "didAskAboutUrlSchemeApi";
const SEEDED_KEY: &str = "urlSchemeApiSeeded";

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

/// The general section after the one-time seeding, or `None` once seeded.
/// An install from before the switch is marked as already asked (the API
/// stays on); a new install is left to be asked. Values already stored win.
pub fn seeded_section(general: &Map<String, Value>) -> Option<Map<String, Value>> {
    if general.get(SEEDED_KEY).and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let mut next = general.clone();
    if crate::store::is_existing_install(general) {
        next.entry(ASKED_KEY.to_string()).or_insert(Value::Bool(true));
    }
    next.insert(SEEDED_KEY.to_string(), Value::Bool(true));
    Some(next)
}

/// Onboarding writes this with its own flags, in the same store update. If
/// the launch seeding failed, the install is still recorded as new, so a
/// later launch cannot read the onboarding flags as an existing install.
pub fn record_new_install_if_unseeded(general: &mut Map<String, Value>) {
    general.entry(SEEDED_KEY.to_string()).or_insert(Value::Bool(true));
}

/// Run once at launch, before onboarding can mark this install as started
/// and before any URL action is handled.
pub fn seed_install_state() {
    let seeded = store::update_store_section(GENERAL_SETTINGS, |section| {
        match seeded_section(section) {
            Some(next) => {
                *section = next;
                true
            }
            None => false,
        }
    });
    if seeded {
        tracing::info!("URL scheme API install state seeded");
    }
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

    fn gate_for(general: &Map<String, Value>) -> Gate {
        let asked = general.get(ASKED_KEY).and_then(Value::as_bool).unwrap_or(false);
        let allowed = general.get(ALLOW_KEY).and_then(Value::as_bool).unwrap_or(true);
        gate(allowed, asked)
    }

    /// The same three profiles the other screenshot migrations test.
    #[test]
    fn existing_installs_keep_running_commands_and_new_installs_are_asked() {
        for (name, general, existing) in [
            ("fresh", Map::new(), false),
            (
                "onboarded",
                section(serde_json::json!({
                    "hasCompletedStartup": true,
                    "hasCompletedOnboarding": true
                })),
                true,
            ),
            (
                "started, not onboarded",
                section(serde_json::json!({
                    "hasCompletedStartup": true,
                    "hasCompletedOnboarding": false
                })),
                true,
            ),
        ] {
            let seeded = seeded_section(&general).expect(name);
            assert_eq!(
                gate_for(&seeded),
                if existing { Gate::Run } else { Gate::Ask },
                "{name}"
            );
            assert_eq!(seeded_section(&seeded), None, "{name} seeds once");
        }
    }

    /// A new install that finishes onboarding later is still asked: the
    /// seeding ran at its first launch, before those flags existed.
    #[test]
    fn a_new_install_stays_asked_after_onboarding() {
        let mut general = seeded_section(&Map::new()).unwrap();
        general.insert("hasCompletedOnboarding".into(), Value::Bool(true));
        general.insert("hasCompletedStartup".into(), Value::Bool(true));
        assert_eq!(seeded_section(&general), None);
        assert_eq!(gate_for(&general), Gate::Ask);
    }

    /// The launch seeding failed, then onboarding saved its flags: the next
    /// launch must still ask, never pre-allow.
    #[test]
    fn a_failed_seed_never_turns_into_approval() {
        let mut general = Map::new();
        general.insert("hasCompletedStartup".into(), Value::Bool(true));
        general.insert("hasCompletedOnboarding".into(), Value::Bool(true));
        record_new_install_if_unseeded(&mut general);
        assert_eq!(seeded_section(&general), None);
        assert_eq!(gate_for(&general), Gate::Ask);

        let mut existing = seeded_section(&section(serde_json::json!({
            "hasCompletedOnboarding": true
        })))
        .unwrap();
        record_new_install_if_unseeded(&mut existing);
        assert_eq!(gate_for(&existing), Gate::Run);
    }

    #[test]
    fn a_stored_answer_is_never_overwritten() {
        let general = section(serde_json::json!({
            "hasCompletedStartup": true,
            "didAskAboutUrlSchemeApi": true,
            "allowUrlSchemeApi": false
        }));
        let seeded = seeded_section(&general).unwrap();
        assert_eq!(gate_for(&seeded), Gate::Drop);
    }

    #[test]
    fn the_first_command_is_asked_about_and_off_drops_everything() {
        assert_eq!(gate(true, false), Gate::Ask);
        assert_eq!(gate(true, true), Gate::Run);
        assert_eq!(gate(false, false), Gate::Drop);
        assert_eq!(gate(false, true), Gate::Drop);
    }
}
