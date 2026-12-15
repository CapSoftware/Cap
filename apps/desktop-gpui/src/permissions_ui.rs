//! The permissions surface's state machine, shared by every entry point.
//!
//! Three ways in, one surface (rendered by `onboarding_window`):
//!
//! 1. First-run onboarding -- the step after Welcome.
//! 2. The revoked-permissions revisit -- `store::should_show_onboarding`
//!    returns true whenever a required permission has been revoked, and the
//!    onboarding window opens straight on the permissions step (the Tauri
//!    app's `permissionsOnly` flow).
//! 3. `CAP_GPUI_AUTO_PERMISSIONS=1` -- the screenshot harness, below.
//!
//! Everything stateful about a row lives here so it can be unit-tested
//! without a window: status classification (via [`permissions::classify`]),
//! the one action a row offers per state, all-granted detection, and the
//! relaunch hint. The polling *lifecycle* lives with the window that owns the
//! poll task (`onboarding_window`); the rules it enforces are documented on
//! [`PermissionsState::all_shown_granted`].

use std::sync::atomic::{AtomicBool, Ordering};

use crate::permissions::{
    self, AttemptedFlags, OSPermission, OSPermissionStatus, OSPermissionsCheck, RawPermissions,
};

/// The single action a not-yet-granted row offers. Granted rows offer none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// `notDetermined`: show the system prompt.
    Request,
    /// `denied` / `restricted` (or a failed request cycle on the boolean
    /// APIs): deep-link the exact System Settings pane.
    OpenSettings,
}

#[derive(Debug, Clone, Copy)]
pub struct PermissionsState {
    raw: Option<RawPermissions>,
    attempted: AttemptedFlags,
    /// A required permission has been routed through System Settings; from
    /// then on the relaunch hint stays up until both required grants land.
    sent_to_settings: bool,
    pub screen_validation_failed: bool,
    settings_only: bool,
    check: OSPermissionsCheck,
}

impl PermissionsState {
    /// Live constructor -- one preflight sweep, no prompting.
    pub fn initial() -> Self {
        let mut this = Self::from_raw(sweep_raw());
        if let Some(spec) = fake_spec() {
            if spec.contains("hint") {
                this.sent_to_settings = true;
            }
            // The boolean APIs cannot report "denied" on their own; a faked
            // denial is an attempted-and-failed request.
            if spec.contains("screen=denied") {
                this.note_request_failed(OSPermission::ScreenRecording);
            }
            if spec.contains("ax=denied") {
                this.note_request_failed(OSPermission::Accessibility);
            }
        }
        this
    }

    pub fn for_onboarding() -> Self {
        let state = Self::initial();
        #[cfg(target_os = "macos")]
        if fake_spec().is_none()
            && let Some(mut raw) = state.raw
            && raw.screen_granted
            && !permissions::screen_capture::confirmed()
        {
            raw.screen_granted = false;
            return Self::from_raw(Some(raw));
        }
        state
    }

    fn screen_validation_failed(raw: Option<RawPermissions>) -> bool {
        #[cfg(target_os = "macos")]
        {
            raw.is_some_and(|raw| !raw.screen_granted)
                && permissions::screen_capture::failed()
                && fake_spec().is_none()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = raw;
            false
        }
    }

    pub fn from_raw(raw: Option<RawPermissions>) -> Self {
        Self::from_raw_when(raw, permissions::grants_are_settings_only())
    }

    fn from_raw_when(raw: Option<RawPermissions>, settings_only: bool) -> Self {
        let attempted = AttemptedFlags::default();
        Self {
            raw,
            attempted,
            sent_to_settings: false,
            screen_validation_failed: Self::screen_validation_failed(raw),
            settings_only,
            check: permissions::classify_when(raw, attempted, settings_only),
        }
    }

    fn reclassify(&mut self) {
        self.check = permissions::classify_when(self.raw, self.attempted, self.settings_only);
    }

    /// Fold in a fresh preflight sweep. Returns true when anything the UI
    /// renders changed.
    pub fn apply_raw(&mut self, raw: Option<RawPermissions>) -> bool {
        let screen_validation_failed = Self::screen_validation_failed(raw);
        if self.raw == raw && self.screen_validation_failed == screen_validation_failed {
            return false;
        }
        self.screen_validation_failed = screen_validation_failed;
        self.raw = raw;
        self.reclassify();
        true
    }

    /// A request cycle for a boolean-API permission (screen recording /
    /// accessibility) ran its grace period without the grant landing: the row
    /// flips from "Grant" to "Open Settings".
    pub fn note_request_failed(&mut self, permission: OSPermission) {
        match permission {
            OSPermission::ScreenRecording => self.attempted.screen = true,
            OSPermission::Accessibility => self.attempted.accessibility = true,
            // AV and IOHID report notDetermined vs denied themselves.
            OSPermission::InputMonitoring | OSPermission::Microphone | OSPermission::Camera => {
                return;
            }
        }
        self.reclassify();
    }

    /// The user was deep-linked into System Settings for this permission.
    pub fn note_settings_opened(&mut self, permission: OSPermission) {
        if permission.required() {
            self.sent_to_settings = true;
        }
    }

    pub fn status(&self, permission: OSPermission) -> OSPermissionStatus {
        self.check.get(permission)
    }

    /// The rows the surface renders, `NotNeeded` filtered out.
    pub fn shown(&self) -> impl Iterator<Item = (OSPermission, OSPermissionStatus)> + '_ {
        OSPermission::ALL
            .iter()
            .map(|&permission| (permission, self.check.get(permission)))
            .filter(|(_, status)| *status != OSPermissionStatus::NotNeeded)
    }

    /// Where the OS can no longer prompt for a permission, an undecided row
    /// goes straight to System Settings instead of waiting out a request that
    /// shows nothing.
    pub fn action(&self, permission: OSPermission) -> Option<RowAction> {
        if permission == OSPermission::ScreenRecording && self.screen_validation_failed {
            return Some(RowAction::OpenSettings);
        }
        match self.check.get(permission) {
            OSPermissionStatus::NotDetermined if !self.can_prompt(permission) => {
                Some(RowAction::OpenSettings)
            }
            OSPermissionStatus::NotDetermined => Some(RowAction::Request),
            OSPermissionStatus::Denied => Some(RowAction::OpenSettings),
            OSPermissionStatus::Granted | OSPermissionStatus::NotNeeded => None,
        }
    }

    fn can_prompt(&self, permission: OSPermission) -> bool {
        match permission {
            OSPermission::ScreenRecording
            | OSPermission::Accessibility
            | OSPermission::InputMonitoring => !self.settings_only,
            OSPermission::Microphone | OSPermission::Camera => true,
        }
    }

    /// The settings-only flow: macOS 27.3 adds Cap to the list only through
    /// the + button under it.
    pub fn settings_only(&self) -> bool {
        self.settings_only
    }

    #[cfg(test)]
    pub fn from_raw_for_test(raw: Option<RawPermissions>) -> Self {
        Self::from_raw_when(raw, false)
    }

    #[cfg(test)]
    pub fn from_raw_settings_only(raw: Option<RawPermissions>) -> Self {
        Self::from_raw_when(raw, true)
    }

    pub fn refreshed_action(
        &mut self,
        permission: OSPermission,
        raw: Option<RawPermissions>,
    ) -> Option<RowAction> {
        self.apply_raw(raw);
        self.action(permission)
    }

    #[cfg(test)]
    pub fn granted_counts(&self) -> (usize, usize) {
        let mut granted = 0;
        let mut total = 0;
        for (_, status) in self.shown() {
            total += 1;
            if status.permitted() {
                granted += 1;
            }
        }
        (granted, total)
    }

    pub fn necessary_granted(&self) -> bool {
        self.check.necessary_granted()
    }

    /// The poll's stop condition: every permission this platform has is
    /// granted. The owning window arms its 1s poll only while the surface is
    /// visible and this is false, and the poll task returns the moment this
    /// turns true -- nothing is left ticking behind a fully-granted surface.
    pub fn all_shown_granted(&self) -> bool {
        self.check.all_permitted()
    }

    /// Whether to show the "grants from System Settings may need a relaunch"
    /// hint -- the Tauri onboarding's "Restart Required" dialog, inline.
    /// Visible after a required request fails or its System Settings pane
    /// is opened, until both required grants have actually landed.
    pub fn relaunch_hint(&self) -> bool {
        (self.sent_to_settings || self.attempted.screen || self.attempted.accessibility)
            && !self.necessary_granted()
    }
}

// ---------------------------------------------------------------------------
// The screenshot-harness hook
// ---------------------------------------------------------------------------

/// The sweep the surface actually consumes: the real preflight, unless the
/// screenshot harness is faking states. Real flows never set the variable.
pub fn sweep_raw() -> Option<RawPermissions> {
    match fake_spec() {
        Some(spec) => parse_fake(&spec),
        None => permissions::check_raw(),
    }
}

pub fn sweep_raw_preflight() -> Option<RawPermissions> {
    match fake_spec() {
        Some(spec) => parse_fake(&spec),
        None => permissions::check_raw_preflight(),
    }
}

fn fake_spec() -> Option<String> {
    std::env::var("CAP_GPUI_FAKE_PERMISSIONS")
        .ok()
        .filter(|spec| !spec.is_empty())
}

/// `CAP_GPUI_FAKE_PERMISSIONS=screen=nd,ax=granted,mic=denied,cam=restricted[,hint]`:
/// the screenshot harness's way to photograph non-granted states on a machine
/// whose TCC grants are all in place, without ever resetting TCC or raising a
/// real prompt. `denied` on screen/ax renders as an attempted-and-failed
/// request (the boolean APIs cannot report "denied" on their own). `hint`
/// pre-arms the relaunch banner.
fn parse_fake(spec: &str) -> Option<RawPermissions> {
    use crate::permissions::MediaAuthorization;

    let mut raw = RawPermissions {
        screen_granted: true,
        accessibility_granted: true,
        input_monitoring: MediaAuthorization::Authorized,
        microphone: MediaAuthorization::Authorized,
        camera: MediaAuthorization::Authorized,
    };
    for token in spec.split(',') {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        let media = match value {
            "granted" => MediaAuthorization::Authorized,
            "nd" => MediaAuthorization::NotDetermined,
            "restricted" => MediaAuthorization::Restricted,
            _ => MediaAuthorization::Denied,
        };
        match key {
            "screen" => raw.screen_granted = value == "granted",
            "ax" => raw.accessibility_granted = value == "granted",
            "im" => raw.input_monitoring = media,
            "mic" => raw.microphone = media,
            "cam" => raw.camera = media,
            _ => {}
        }
    }
    Some(raw)
}

static FORCE_SURFACE: AtomicBool = AtomicBool::new(false);

/// `CAP_GPUI_AUTO_PERMISSIONS=1`: open the permissions surface regardless of
/// store flags or current grants -- unprivileged synthetic clicks are
/// dropped, so the screenshot harness needs a way in, the same reason every
/// other `CAP_GPUI_AUTO_*` hook exists. Checking is preflight-only, so this
/// never triggers a TCC prompt by itself.
pub fn auto_open_from_env(cx: &mut gpui::App) {
    if std::env::var("CAP_GPUI_AUTO_PERMISSIONS").is_ok_and(|value| value == "1") {
        FORCE_SURFACE.store(true, Ordering::Release);
        crate::app_windows::open_onboarding(cx);
    }
}

/// Whether the harness forced the surface open. Read by the onboarding
/// window to pin the step to Permissions and to suppress the all-granted
/// auto-finish (which would close the window before a screenshot lands).
pub fn surface_forced() -> bool {
    FORCE_SURFACE.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::MediaAuthorization;

    #[test]
    fn fake_spec_parses_every_state() {
        let parsed = parse_fake("screen=nd,ax=granted,mic=denied,cam=restricted,hint").unwrap();
        assert!(!parsed.screen_granted);
        assert!(parsed.accessibility_granted);
        assert_eq!(parsed.microphone, MediaAuthorization::Denied);
        assert_eq!(parsed.camera, MediaAuthorization::Restricted);

        // Unknown keys and bare tokens are ignored; defaults are granted.
        let parsed = parse_fake("hint,nonsense=1").unwrap();
        assert!(parsed.screen_granted);
        assert!(parsed.accessibility_granted);
        assert_eq!(parsed.microphone, MediaAuthorization::Authorized);
        assert_eq!(parsed.camera, MediaAuthorization::Authorized);
    }

    fn raw(
        screen: bool,
        ax: bool,
        mic: MediaAuthorization,
        camera: MediaAuthorization,
    ) -> Option<RawPermissions> {
        Some(RawPermissions {
            screen_granted: screen,
            accessibility_granted: ax,
            input_monitoring: MediaAuthorization::NotDetermined,
            microphone: mic,
            camera,
        })
    }

    fn fresh_ungranted() -> PermissionsState {
        PermissionsState::from_raw_for_test(raw(
            false,
            false,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        ))
    }

    #[test]
    fn settings_only_rows_skip_dead_prompts_and_hide_accessibility() {
        let state = PermissionsState::from_raw_settings_only(raw(
            false,
            false,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        ));
        assert!(state.settings_only());
        assert_eq!(
            state.action(OSPermission::ScreenRecording),
            Some(RowAction::OpenSettings)
        );
        assert_eq!(
            state.action(OSPermission::Microphone),
            Some(RowAction::Request)
        );
        assert_eq!(state.action(OSPermission::Camera), Some(RowAction::Request));
        assert_eq!(
            state.action(OSPermission::InputMonitoring),
            Some(RowAction::OpenSettings)
        );
        assert!(!OSPermission::InputMonitoring.required());
        assert!(
            state
                .shown()
                .all(|(permission, _)| permission != OSPermission::Accessibility)
        );
        assert!(
            state
                .shown()
                .any(|(permission, _)| permission == OSPermission::InputMonitoring)
        );
        assert!(!state.necessary_granted());

        let granted = PermissionsState::from_raw_settings_only(raw(
            true,
            false,
            MediaAuthorization::Denied,
            MediaAuthorization::NotDetermined,
        ));
        assert!(granted.necessary_granted());
        assert_eq!(granted.granted_counts(), (1, 4));
    }

    #[test]
    fn fresh_rows_all_offer_request() {
        let state = fresh_ungranted();
        assert!(
            state
                .shown()
                .all(|(permission, _)| permission != OSPermission::InputMonitoring)
        );
        for (permission, _) in state.shown() {
            assert_eq!(state.action(permission), Some(RowAction::Request));
        }
        assert_eq!(state.granted_counts(), (0, 4));
        assert!(!state.all_shown_granted());
        assert!(!state.necessary_granted());
        assert!(!state.relaunch_hint());
    }

    #[test]
    fn failed_validation_keeps_settings_available_without_prompting_again() {
        let mut state = fresh_ungranted();
        state.screen_validation_failed = true;
        assert_eq!(
            state.action(OSPermission::ScreenRecording),
            Some(RowAction::OpenSettings)
        );
        assert!(!state.necessary_granted());
        assert!(state.apply_raw(raw(
            true,
            true,
            MediaAuthorization::Denied,
            MediaAuthorization::Denied
        )));
        assert!(!state.screen_validation_failed);
        assert!(state.necessary_granted());
    }

    #[test]
    fn failed_request_flips_boolean_rows_to_settings() {
        let mut state = fresh_ungranted();
        state.note_request_failed(OSPermission::ScreenRecording);
        assert_eq!(
            state.action(OSPermission::ScreenRecording),
            Some(RowAction::OpenSettings)
        );
        // The others are untouched.
        assert_eq!(
            state.action(OSPermission::Accessibility),
            Some(RowAction::Request)
        );
        assert_eq!(
            state.action(OSPermission::Microphone),
            Some(RowAction::Request)
        );
    }

    #[test]
    fn media_denial_offers_settings_without_any_attempt() {
        let state = PermissionsState::from_raw_for_test(raw(
            false,
            false,
            MediaAuthorization::Denied,
            MediaAuthorization::Restricted,
        ));
        assert_eq!(
            state.action(OSPermission::Microphone),
            Some(RowAction::OpenSettings)
        );
        assert_eq!(
            state.action(OSPermission::Camera),
            Some(RowAction::OpenSettings)
        );
    }

    #[test]
    fn media_not_determined_still_requests_after_other_attempts() {
        // The old single-`interacted` flag turned a never-asked camera into
        // "Open Settings" the moment any other row was touched; the fixed
        // classification must not.
        let mut state = fresh_ungranted();
        state.note_request_failed(OSPermission::ScreenRecording);
        state.note_request_failed(OSPermission::Accessibility);
        assert_eq!(state.action(OSPermission::Camera), Some(RowAction::Request));
        assert_eq!(
            state.action(OSPermission::Microphone),
            Some(RowAction::Request)
        );
    }

    #[test]
    fn grant_landing_clears_the_action_and_stops_everything() {
        let mut state = fresh_ungranted();
        state.note_request_failed(OSPermission::ScreenRecording);

        let changed = state.apply_raw(raw(
            true,
            true,
            MediaAuthorization::Authorized,
            MediaAuthorization::Authorized,
        ));
        assert!(changed);
        for &permission in OSPermission::ALL {
            assert_eq!(state.action(permission), None);
        }
        assert!(state.all_shown_granted(), "poll stop condition");
        assert_eq!(state.granted_counts(), (4, 4));
    }

    #[test]
    fn stale_request_is_skipped_when_permission_was_already_granted() {
        for &permission in OSPermission::ALL
            .iter()
            .filter(|&&permission| permission != OSPermission::InputMonitoring)
        {
            let mut state = fresh_ungranted();
            assert_eq!(state.action(permission), Some(RowAction::Request));

            let action = state.refreshed_action(
                permission,
                raw(
                    true,
                    true,
                    MediaAuthorization::Authorized,
                    MediaAuthorization::Authorized,
                ),
            );

            assert_eq!(action, None);
            assert_eq!(state.status(permission), OSPermissionStatus::Granted);
        }
    }

    #[test]
    fn stale_settings_action_is_skipped_after_permission_is_granted() {
        let mut state = fresh_ungranted();
        state.note_request_failed(OSPermission::ScreenRecording);
        assert_eq!(
            state.action(OSPermission::ScreenRecording),
            Some(RowAction::OpenSettings)
        );

        let action = state.refreshed_action(
            OSPermission::ScreenRecording,
            raw(
                true,
                false,
                MediaAuthorization::NotDetermined,
                MediaAuthorization::NotDetermined,
            ),
        );

        assert_eq!(action, None);
        assert_eq!(
            state.status(OSPermission::ScreenRecording),
            OSPermissionStatus::Granted
        );
    }

    #[test]
    fn refreshed_denial_opens_settings_instead_of_requesting_again() {
        let mut state = fresh_ungranted();

        let action = state.refreshed_action(
            OSPermission::Microphone,
            raw(
                false,
                false,
                MediaAuthorization::Denied,
                MediaAuthorization::NotDetermined,
            ),
        );

        assert_eq!(action, Some(RowAction::OpenSettings));
    }

    #[test]
    fn apply_raw_reports_no_change_for_identical_sweeps() {
        let mut state = fresh_ungranted();
        let same = raw(
            false,
            false,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        );
        assert!(!state.apply_raw(same));
    }

    #[test]
    fn relaunch_hint_tracks_required_settings_trips_only() {
        let mut state = fresh_ungranted();

        // Optional permissions never raise it.
        state.note_settings_opened(OSPermission::Camera);
        assert!(!state.relaunch_hint());

        state.note_settings_opened(OSPermission::ScreenRecording);
        assert!(state.relaunch_hint());

        // Both required grants landing clears it.
        state.apply_raw(raw(
            true,
            true,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        ));
        assert!(!state.relaunch_hint());
    }

    #[test]
    fn platform_without_permissions_shows_no_rows() {
        let state = PermissionsState::from_raw_for_test(None);
        assert_eq!(state.shown().count(), 0);
        assert_eq!(state.granted_counts(), (0, 0));
        assert!(state.all_shown_granted());
        assert!(state.necessary_granted());
    }

    #[test]
    fn necessary_ignores_optional_rows() {
        let state = PermissionsState::from_raw_for_test(raw(
            true,
            true,
            MediaAuthorization::Denied,
            MediaAuthorization::NotDetermined,
        ));
        assert!(state.necessary_granted());
        assert!(!state.all_shown_granted());
        assert_eq!(state.granted_counts(), (2, 4));
    }
}
