//! The URL scheme API switch (Settings › General › Automation) and its
//! first-use prompt. Another app can drive Cap through `cap-desktop://`
//! links; the first link asks whether other apps may control Cap, and
//! "Don't Allow" turns the API off until the switch is turned back on. Every
//! install is asked once, existing ones too. Sign-in callbacks are not
//! actions and never reach this gate.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Map, Value};

#[cfg(not(target_os = "macos"))]
use crate::i18n::tr;
use crate::store::{self, GENERAL_SETTINGS};

const ALLOW_KEY: &str = "allowUrlSchemeApi";
const ASKED_KEY: &str = "didAskAboutUrlSchemeApi";

/// A denial holds for the rest of the session even if saving it failed, so
/// a failed write can never leave the API open.
static DENIED: AtomicBool = AtomicBool::new(false);
static SWITCH_REVISION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn switch_revision() -> u64 {
    SWITCH_REVISION.load(Ordering::Acquire)
}

#[cfg(target_os = "macos")]
pub(crate) fn interrupt_first_use(revision: u64) {
    // Invalidate both queues at Hide, before a fresh link can arrive during sheet teardown.
    if SWITCH_REVISION
        .compare_exchange(
            revision,
            revision.wrapping_add(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
    {
        crate::deeplink::invalidate_stop();
    }
}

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
    SWITCH_REVISION.fetch_add(1, Ordering::AcqRel);
    crate::deeplink::invalidate_stop();
    #[cfg(target_os = "macos")]
    crate::deeplink::consent::invalidate();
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
#[cfg(not(target_os = "macos"))]
pub fn ask(command: &str) -> bool {
    crate::platform::activate_app();
    explicitly_allowed(
        tr::url_api::prompt::title(),
        &tr::url_api::prompt::message(command),
        tr::url_api::prompt::allow(),
        tr::url_api::prompt::deny(),
    )
}

#[cfg(target_os = "windows")]
fn explicitly_allowed(title: &str, message: &str, accept: &str, cancel: &str) -> bool {
    crate::platform::url_scheme_prompt(title, message, accept, cancel)
}

/// Cap's own dialog window even where zenity is installed: zenity's question
/// makes the accept button the default.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn explicitly_allowed(title: &str, message: &str, accept: &str, cancel: &str) -> bool {
    let request = crate::linux_dialog::Request {
        title: title.to_string(),
        message: message.to_string(),
        accept: accept.to_string(),
        cancel: Some(cancel.to_string()),
        cancel_filled: true,
    };
    crate::linux_dialog::show(&request)
        .unwrap_or_else(|| crate::platform::confirm_dialog(title, message, accept, cancel, true))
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
