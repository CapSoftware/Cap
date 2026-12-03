//! The URL scheme API switch (Settings › General › API) and its first-use
//! prompt. Another app can drive Cap through `cap-desktop://action` URLs; the
//! first such command asks whether external apps may control Cap, and
//! "Don't Allow" turns the API off until the switch is turned back on.
//! Sign-in callbacks are not actions and never reach this gate.

use serde_json::Value;

use crate::i18n::tr;
use crate::store::{self, GENERAL_SETTINGS};

const ALLOW_KEY: &str = "allowUrlSchemeApi";
const ASKED_KEY: &str = "didAskAboutUrlSchemeApi";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Run,
    Ask,
    Drop,
}

/// The API is on unless turned off; the first command is asked about.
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
    flag(ALLOW_KEY).unwrap_or(true)
}

pub fn current_gate() -> Gate {
    gate(allowed(), flag(ASKED_KEY).unwrap_or(false))
}

pub fn set_allowed(on: bool) -> bool {
    store::set_store_setting(GENERAL_SETTINGS, ALLOW_KEY, Value::Bool(on))
}

/// The prompt's answer stands: "Launch & Allow" keeps the API on and stops
/// asking, "Don't Allow" turns it off.
pub fn remember_answer(allow: bool) {
    if !store::set_store_setting(GENERAL_SETTINGS, ASKED_KEY, Value::Bool(true))
        || !set_allowed(allow)
    {
        tracing::warn!("saving the URL scheme API answer failed");
    }
}

/// Asks about one command, showing it the way it arrived. "Don't Allow" is
/// the default button (Return), as in the reference. Modal, so it runs from
/// a task with no borrow held.
pub fn ask(command: &str) -> bool {
    crate::platform::activate_app();
    let denied = crate::platform::confirm_dialog(
        tr::url_api::prompt::title(),
        &tr::url_api::prompt::message(command),
        tr::url_api::prompt::deny(),
        tr::url_api::prompt::allow(),
        true,
    );
    !denied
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
