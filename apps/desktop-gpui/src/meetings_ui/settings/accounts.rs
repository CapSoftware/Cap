//! Google Calendar and Outlook sign-in rows, shared by the setup window's
//! calendar step and the Calendars section in Settings. Each surface draws
//! the rows in its own style; what a row says and does lives here.

use cap_calendar::SourceKind;
use gpui::{App, Context};

use super::shared;
use crate::{
    i18n::tr,
    meetings::{
        CalendarSource, Meetings,
        accounts::{self, ConnectError, ConnectState, Provider},
    },
};

pub(crate) const PROVIDERS: [Provider; 2] = [Provider::Google, Provider::Microsoft];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LinkForm {
    #[default]
    Closed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Available,
    Unavailable,
    /// Another provider's sign-in is in progress.
    Blocked,
    Waiting,
    Finishing,
    Failed(ConnectError),
    Connected(String),
}

impl Phase {
    pub(crate) fn action_enabled(&self) -> bool {
        !matches!(self, Self::Blocked | Self::Unavailable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountRow {
    pub provider: Provider,
    pub phase: Phase,
}

pub(crate) fn slug(provider: Provider) -> &'static str {
    match provider {
        Provider::Google => "google",
        Provider::Microsoft => "microsoft",
    }
}

fn kind(provider: Provider) -> SourceKind {
    match provider {
        Provider::Google => SourceKind::Google,
        Provider::Microsoft => SourceKind::Microsoft,
    }
}

/// The account a calendar source signs in to; `None` for links and the
/// calendars on this computer.
pub(crate) fn provider_of(kind: SourceKind) -> Option<Provider> {
    PROVIDERS
        .into_iter()
        .find(|provider| self::kind(*provider) == kind)
}

pub(crate) fn source_provider(sources: &[CalendarSource], id: &str) -> Option<Provider> {
    sources
        .iter()
        .find(|source| source.id == id)
        .and_then(|source| provider_of(source.config.kind()))
}

/// Where the person removes Cap's access from the account itself. Disconnect
/// only forgets the sign-in on this computer: Google ends the grant on every
/// computer at once, so that stays the person's choice, made on Google's own
/// page. Microsoft has one page for personal accounts and another for work
/// ones, and Cap cannot tell which it holds, so it links neither.
pub(crate) fn remove_access_url(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::Google => Some("https://myaccount.google.com/connections"),
        Provider::Microsoft => None,
    }
}

fn fake_phase(provider: Provider) -> Option<Phase> {
    let value = shared::fake(slug(provider))?;
    Some(match value.as_str() {
        "unavailable" => Phase::Unavailable,
        "waiting" => Phase::Waiting,
        "finishing" => Phase::Finishing,
        "blocked" => Phase::Blocked,
        "failed" => Phase::Failed(ConnectError::Network),
        "denied" => Phase::Failed(ConnectError::Denied),
        "cancelled" => Phase::Failed(ConnectError::Cancelled),
        "connected" => Phase::Connected(match provider {
            Provider::Google => "work@example.com".into(),
            Provider::Microsoft => "team@example.org".into(),
        }),
        _ => Phase::Available,
    })
}

pub(crate) fn rows(cx: &App) -> Vec<AccountRow> {
    rows_of(cx, offered)
}

pub(crate) fn rows_of(cx: &App, offered: impl Fn(Provider) -> bool) -> Vec<AccountRow> {
    let Some(meetings) = Meetings::try_global(cx) else {
        return Vec::new();
    };
    let m = meetings.read(cx);
    let state = m.calendar_connect_state();
    PROVIDERS
        .into_iter()
        .map(|provider| {
            let connected = m
                .calendar_sources()
                .iter()
                .find(|source| source.config.kind() == kind(provider))
                .map(|source| source.name.clone());
            let phase = fake_phase(provider).unwrap_or_else(|| {
                phase_for(provider, state, connected, accounts::configured(provider))
            });
            AccountRow { provider, phase }
        })
        .collect()
}

pub(crate) fn phase_for(
    provider: Provider,
    state: ConnectState,
    connected: Option<String>,
    configured: bool,
) -> Phase {
    match state {
        ConnectState::WaitingForBrowser(p) if p == provider => Phase::Waiting,
        ConnectState::Finishing(p) if p == provider => Phase::Finishing,
        ConnectState::Failed(p, error) if p == provider && connected.is_none() && configured => {
            Phase::Failed(error)
        }
        _ if connected.is_some() => Phase::Connected(connected.unwrap_or_default()),
        _ if !configured => Phase::Unavailable,
        _ if state.busy().is_some() => Phase::Blocked,
        _ => Phase::Available,
    }
}

pub(crate) fn connect<T: 'static>(provider: Provider, cx: &mut Context<T>) {
    if let Some(meetings) = Meetings::try_global(cx) {
        let owner = cx.entity();
        meetings.update(cx, |m, cx| m.connect_calendar_account(provider, &owner, cx));
    }
}

pub(crate) fn cancel(cx: &mut App) {
    if let Some(meetings) = Meetings::try_global(cx) {
        meetings.update(cx, |m, cx| m.cancel_calendar_connect(cx));
    }
}

pub(crate) fn name(provider: Provider) -> &'static str {
    match provider {
        Provider::Google => tr::settings::meetings::accounts::google(),
        Provider::Microsoft => tr::settings::meetings::accounts::outlook(),
    }
}

pub(crate) fn icon(provider: Provider) -> &'static str {
    match provider {
        Provider::Google => "icons/google.svg",
        Provider::Microsoft => "icons/microsoft.svg",
    }
}

/// The line under the provider's name.
pub(crate) fn detail(row: &AccountRow) -> String {
    match &row.phase {
        Phase::Unavailable => match row.provider {
            Provider::Google => tr::settings::meetings::accounts::google_unavailable(),
            Provider::Microsoft => tr::settings::meetings::accounts::outlook_unavailable(),
        }
        .to_string(),
        Phase::Available | Phase::Blocked => match row.provider {
            Provider::Google => tr::settings::meetings::accounts::google_detail(),
            Provider::Microsoft => tr::settings::meetings::accounts::outlook_detail(),
        }
        .to_string(),
        Phase::Waiting => tr::settings::meetings::accounts::waiting().to_string(),
        Phase::Finishing => tr::settings::meetings::accounts::finishing().to_string(),
        Phase::Failed(error) => error_text(*error).to_string(),
        Phase::Connected(account) if account.trim().is_empty() => {
            tr::settings::meetings::accounts::connected().to_string()
        }
        Phase::Connected(account) => crate::streaming_mode::contact(account).into_owned(),
    }
}

pub(crate) fn error_text(error: ConnectError) -> &'static str {
    match error {
        ConnectError::NotConfigured => tr::settings::meetings::accounts::error_not_configured(),
        ConnectError::Cancelled => tr::settings::meetings::accounts::error_cancelled(),
        ConnectError::Denied => tr::settings::meetings::accounts::error_denied(),
        ConnectError::Network => tr::settings::meetings::accounts::error_network(),
        ConnectError::Rejected => tr::settings::meetings::accounts::error_rejected(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Connect,
    TryAgain,
    Cancel,
}

/// The one button a row offers, if any.
pub(crate) fn action(phase: &Phase) -> Option<Action> {
    match phase {
        Phase::Available | Phase::Blocked | Phase::Unavailable => Some(Action::Connect),
        Phase::Failed(_) => Some(Action::TryAgain),
        Phase::Waiting | Phase::Finishing => Some(Action::Cancel),
        Phase::Connected(_) => None,
    }
}

pub(crate) fn action_label(action: Action) -> &'static str {
    match action {
        Action::Connect => tr::settings::meetings::accounts::connect(),
        Action::TryAgain => tr::settings::meetings::accounts::try_again(),
        Action::Cancel => tr::settings::meetings::accounts::cancel(),
    }
}

pub(crate) fn run<T: 'static>(action: Action, provider: Provider, cx: &mut Context<T>) {
    match action {
        Action::Connect | Action::TryAgain => connect(provider, cx),
        Action::Cancel => cancel(cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_oauth_never_replaces_an_account_with_a_link() {
        for provider in PROVIDERS {
            let phase = phase_for(provider, ConnectState::Idle, None, false);
            assert_eq!(phase, Phase::Unavailable);
            assert_eq!(action(&phase), Some(Action::Connect));
            assert!(!phase.action_enabled());
            assert_eq!(
                phase_for(provider, ConnectState::Idle, Some("Work".into()), false),
                Phase::Connected("Work".into())
            );
            assert_eq!(
                phase_for(
                    provider,
                    ConnectState::Failed(provider, ConnectError::NotConfigured),
                    None,
                    false
                ),
                Phase::Unavailable
            );
        }
    }

    #[test]
    fn each_connect_state_maps_to_one_phase_per_provider() {
        let google = Provider::Google;
        let microsoft = Provider::Microsoft;
        assert_eq!(
            phase_for(google, ConnectState::Idle, None, true),
            Phase::Available
        );
        assert_eq!(
            phase_for(google, ConnectState::WaitingForBrowser(google), None, true),
            Phase::Waiting
        );
        assert_eq!(
            phase_for(
                microsoft,
                ConnectState::WaitingForBrowser(google),
                None,
                true
            ),
            Phase::Blocked,
            "one sign-in at a time"
        );
        assert_eq!(
            phase_for(google, ConnectState::Finishing(google), None, true),
            Phase::Finishing
        );
        assert_eq!(
            phase_for(
                google,
                ConnectState::Failed(google, ConnectError::Denied),
                None,
                true
            ),
            Phase::Failed(ConnectError::Denied)
        );
        assert_eq!(
            phase_for(
                microsoft,
                ConnectState::Failed(google, ConnectError::Denied),
                None,
                true
            ),
            Phase::Available
        );
        assert_eq!(
            phase_for(google, ConnectState::Idle, Some("a@b.c".into()), true),
            Phase::Connected("a@b.c".into())
        );
        assert_eq!(action(&Phase::Waiting), Some(Action::Cancel));
        assert_eq!(
            action(&Phase::Failed(ConnectError::Network)),
            Some(Action::TryAgain)
        );
        assert_eq!(action(&Phase::Connected(String::new())), None);
    }
}
