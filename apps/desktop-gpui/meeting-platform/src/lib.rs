#[cfg(any(windows, test))]
pub(crate) mod call_output;
pub mod resample;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
#[path = "../../../../crates/recording/src/sources/screen_capture/linux/pactl_subscribe.rs"]
mod pactl_subscribe;
#[cfg(target_os = "linux")]
pub use pactl_subscribe::spawn as spawn_pactl_subscribe;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

#[cfg(target_os = "macos")]
pub use macos::system_tap::{
    SystemAudioTap, TapChunk, TapError, TapStats, others_playing, system_tap_supported,
    warm_screen_reader_lookup,
};
#[cfg(target_os = "macos")]
pub use macos::tcc::{
    AudioCapturePermission, audio_capture_permission, request_audio_capture_permission,
};

/// The name of the device a note's computer audio is read through on macOS.
/// The app that made it finds it among its own inputs while it exists.
pub const CAPTURE_DEVICE_NAME: &str = "Cap meeting audio";

/// A screen-reader-free capture whose activation did not complete in time, or
/// whose earlier activations are still held: the audio system is stuck there.
pub const READER_FREE_HELD: &str = "the reader-free loopback did not open in time";

/// The longest a failed screen-reader-free open may have taken and still be
/// tried again at once.
pub const READER_FREE_RETRY_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether a failed screen-reader-free open is worth an immediate retry: only
/// one that failed fast. A held or slow one is not: each retry could wait as
/// long again, while the default output, the fallback, waits behind it.
pub fn retries_reader_free(error: &str, took: std::time::Duration) -> bool {
    error != READER_FREE_HELD && took <= READER_FREE_RETRY_WITHIN
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserProbe {
    pub urls: Vec<String>,
    pub titles: Vec<String>,
    pub complete: bool,
    pub trusted: bool,
}

#[cfg(windows)]
pub use call_output::{Followed, Meant};
#[cfg(target_os = "macos")]
pub use macos::browser_probe::{accessibility_trusted, probe_browser};
#[cfg(windows)]
pub use windows::follow::{CallOutputWatch, EndpointLoopback, FOLLOW_HELD, join_mta};
#[cfg(windows)]
pub use windows::reader::{ReaderFreeLoopback, running_reader};
#[cfg(windows)]
pub use windows::uia::probe_browser;
#[cfg(target_os = "linux")]
pub use linux::browser_probe::{accessibility_bus_enabled, probe_browser};

/// Only macOS puts reading other apps behind a permission; elsewhere there is
/// nothing to grant, so no hint asks for one.
#[cfg(not(target_os = "macos"))]
pub fn accessibility_trusted() -> bool {
    true
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn probe_browser(_pid: u32) -> BrowserProbe {
    BrowserProbe::default()
}

/// What a meeting app's windows say about who is speaking: raw labels that
/// mention speaking or mark the user's own tile. Empty where the platform
/// cannot read other apps' interfaces (or Cap is not allowed to).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpeakerLabels {
    pub labels: Vec<String>,
    pub trusted: bool,
    pub complete: bool,
    pub visited: usize,
    pub took: std::time::Duration,
}

/// Whether this platform can read a meeting app's interface for speaker
/// names (macOS accessibility, Windows UI Automation).
pub const READS_MEETING_APPS: bool = cfg!(any(target_os = "macos", windows));

/// Whether Cap offers to name speakers from the meeting app on this platform.
/// Off until a real call app is shown to say who is talking in a way the
/// reader understands: Zoom (desktop and in the browser) on macOS and Windows
/// does not, so Cap neither shows the option nor asks for access it would use.
pub const NAMES_FROM_MEETING_APPS: bool = false;

/// The most labels one look sends up.
#[cfg(any(target_os = "macos", windows))]
pub(crate) const MAX_LABELS: usize = 64;

/// Labels worth sending up: they talk about speaking, or mark the user's tile.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn interesting_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    label.chars().count() <= 120
        && ["speaking", "talking", "active speaker", "(you)", "(me)"]
            .iter()
            .any(|m| lower.contains(m))
}

#[cfg(target_os = "macos")]
pub use macos::speaker_labels::speaker_labels;
#[cfg(windows)]
pub use windows::uia::speaker_labels;

/// Linux reads nothing yet; the meeting still gets names from what was said
/// and the calendar.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn speaker_labels(_pid: u32, _browser: bool, _pages: &'static [&'static str]) -> SpeakerLabels {
    SpeakerLabels::default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarAccess {
    Granted,
    Denied,
    NotDetermined,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttendeeStatus {
    Accepted,
    Declined,
    Tentative,
    Pending,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemAttendee {
    pub name: Option<String>,
    pub email: Option<String>,
    pub is_self: bool,
    pub status: AttendeeStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemCalendar {
    pub id: String,
    pub title: String,
    pub subscribed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemCalendarEvent {
    pub id: String,
    pub recurring: bool,
    pub calendar_id: String,
    pub calendar_title: String,
    pub title: String,
    pub start_unix_ms: i64,
    pub end_unix_ms: i64,
    pub all_day: bool,
    pub location: Option<String>,
    pub notes: Option<String>,
    pub url: Option<String>,
    pub organizer: Option<SystemAttendee>,
    pub attendees: Vec<SystemAttendee>,
    pub cancelled: bool,
}

#[cfg(target_os = "linux")]
pub use linux::system_calendar::{
    calendar_access, request_calendar_access, system_calendars, system_events,
};
#[cfg(target_os = "macos")]
pub use macos::system_calendar::{
    calendar_access, request_calendar_access, system_calendars, system_events,
};

pub struct CalendarWatcher {
    #[cfg(target_os = "macos")]
    _inner: macos::system_calendar::StoreWatcher,
    #[cfg(target_os = "linux")]
    _inner: linux::system_calendar::StoreWatcher,
}

impl CalendarWatcher {
    #[cfg(target_os = "macos")]
    pub fn spawn(changes: flume::Sender<()>) -> Option<Self> {
        Some(Self {
            _inner: macos::system_calendar::StoreWatcher::spawn(changes),
        })
    }

    #[cfg(target_os = "linux")]
    pub fn spawn(changes: flume::Sender<()>) -> Option<Self> {
        linux::system_calendar::StoreWatcher::spawn(changes).map(|inner| Self { _inner: inner })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn spawn(_changes: flume::Sender<()>) -> Option<Self> {
        None
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn calendar_access() -> CalendarAccess {
    CalendarAccess::Unsupported
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn request_calendar_access(done: impl FnOnce(bool) + Send + 'static) {
    done(false);
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn system_calendars() -> Result<Vec<SystemCalendar>, CalendarAccess> {
    Err(CalendarAccess::Unsupported)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn system_events(
    _start_unix_ms: i64,
    _end_unix_ms: i64,
) -> Result<Vec<SystemCalendarEvent>, CalendarAccess> {
    Err(CalendarAccess::Unsupported)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MicClient {
    pub id: String,
    pub raw_id: String,
    pub pid: u32,
    pub device_uid: Option<String>,
    /// Every input device the process records from. On an aggregate device macOS reports each
    /// sub-device in the aggregate's order, never the aggregate; `device_uid` is the first.
    pub device_uids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MicSnapshot {
    pub clients: Vec<MicClient>,
    pub mic_in_use: bool,
    pub attributed: bool,
    pub default_input: Option<String>,
    pub input_devices: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error("microphone activity cannot be observed on this system: {0}")]
    Unsupported(String),
    #[error("failed to start the microphone activity watcher: {0}")]
    Start(String),
}

pub struct MicWatcher {
    _inner: platform::mic_clients::Watcher,
}

impl MicWatcher {
    pub fn spawn(updates: flume::Sender<MicSnapshot>) -> Result<Self, WatchError> {
        platform::mic_clients::Watcher::spawn(updates).map(|inner| Self { _inner: inner })
    }
}

pub fn snapshot_now() -> MicSnapshot {
    platform::mic_clients::snapshot_now()
}

#[cfg(test)]
mod reader_free_retry_tests {
    use super::*;

    #[test]
    fn only_a_reader_free_open_that_failed_fast_is_tried_again_at_once() {
        use std::time::Duration;
        let fast = Duration::from_millis(40);
        let slow = Duration::from_millis(3_800);
        assert!(!retries_reader_free(READER_FREE_HELD, fast), "held");
        assert!(!retries_reader_free(READER_FREE_HELD, slow), "held and slow");
        assert!(
            !retries_reader_free("AUDCLNT_E_DEVICE_INVALIDATED", slow),
            "a real error that took seconds"
        );
        assert!(
            retries_reader_free("AUDCLNT_E_DEVICE_INVALIDATED", fast),
            "a fast transient error"
        );
        assert!(retries_reader_free("x", READER_FREE_RETRY_WITHIN), "at the bound");
    }
}
