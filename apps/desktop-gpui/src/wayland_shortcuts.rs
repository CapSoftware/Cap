//! Cap's shortcuts on Wayland. The key grabs `hotkeys` registers go through
//! X11, which reaches a Wayland desktop only while an X11 app has focus, so on
//! Wayland the screenshot, recording and Notes shortcuts are also registered
//! with the desktop through the GlobalShortcuts portal, the way the recording
//! Stop control is (`hotkeys::reserve_wayland_stop`). The desktop asks the
//! user to approve them the first time and keeps the answer. Where there is no
//! portal the X11 grabs stay the only ones, as before.
//!
//! GNOME keeps one stored set of shortcuts per app, and every bind replaces it
//! with exactly the shortcuts that bind asked for, also a bind it grants
//! without asking. So every Cap bind asks for the recording Stop shortcut and
//! the other shortcuts together ([`crate::hotkeys::portal_bind`]), and
//! only one Cap session is open at a time: a recording's Stop session takes
//! over the other shortcuts ([`hold_for_recording`]) and hands them back
//! when it ends ([`release_from_recording`]).

use gpui::{App, Global};

use crate::hotkeys::HotkeyAction;
use crate::store;

/// Where the desktop's shortcuts for Cap stand, for the Shortcuts page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Ready,
    /// Some or all were not approved: the dialog was dismissed, or the desktop
    /// kept or dropped only part of them.
    Declined,
    Unavailable,
}

/// `id` is the store key, which the portal also uses as the shortcut id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) id: &'static str,
    pub(crate) description: &'static str,
    pub(crate) trigger: Option<String>,
}

struct WaylandShortcuts {
    generation: u64,
    state: Option<State>,
    requested: Vec<Request>,
    cancel: Option<flume::Sender<()>>,
    worker: Option<tokio::task::JoinHandle<bool>>,
    recording: Option<RecordingLease>,
    /// The user dismissed the desktop's dialog for this set. `Declined` alone
    /// also covers a set the desktop approved only in part.
    dismissed: bool,
}

#[derive(Clone, Copy)]
struct RecordingLease {
    state_before: Option<State>,
    dismissed_before: bool,
    approved: bool,
}

/// What a recording's Stop session binds besides Stop, and the idle session
/// it must wait for: the desktop has to drop that session's shortcuts before
/// the same ones are bound again.
#[derive(Default)]
pub(crate) struct RecordingHold {
    pub(crate) screenshots: Vec<Request>,
    /// Resolves to whether that session was closed.
    pub(crate) idle_session: Option<tokio::task::JoinHandle<bool>>,
}

impl Global for WaylandShortcuts {}

enum Event {
    Ready(usize),
    Declined,
    Unavailable(String),
    Activated(String),
}

/// The state to show, or `None` outside Wayland or with no shortcut the
/// desktop takes set.
pub fn state(cx: &App) -> Option<State> {
    cx.try_global::<WaylandShortcuts>()
        .and_then(|shortcuts| shortcuts.state)
}

/// Hyprland's portal takes the shortcuts but binds no key to them: the user
/// does, in its config, with the `global` dispatcher.
pub fn bound_in_compositor_config() -> bool {
    is_hyprland(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

fn is_hyprland(current_desktop: &str) -> bool {
    current_desktop
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("hyprland"))
}

/// Registers the store's shortcuts with the desktop, or registers
/// them again if they changed. Runs whenever `hotkeys` registers the store's
/// bindings.
pub fn sync(cx: &mut App) {
    if !crate::app_windows::uses_wayland() {
        return;
    }
    let requested = requests(&store::hotkeys_raw());
    if let Some(shortcuts) = cx.try_global::<WaylandShortcuts>()
        && (shortcuts.recording.is_some()
            || (shortcuts.requested == requested && shortcuts.state != Some(State::Unavailable)))
    {
        return;
    }
    start(requested, cx);
}

/// Closes the idle session for a recording whose Stop session binds the
/// screenshot shortcuts with Stop, so GNOME's one stored set keeps both.
pub(crate) fn hold_for_recording(cx: &mut App) -> RecordingHold {
    if !crate::app_windows::uses_wayland() {
        return RecordingHold::default();
    }
    let (generation, state_before, dismissed_before, idle_session) =
        if cx.has_global::<WaylandShortcuts>() {
            let shortcuts = cx.global_mut::<WaylandShortcuts>();
            if let Some(cancel) = shortcuts.cancel.take() {
                let _ = cancel.send(());
            }
            let (state_before, dismissed_before) = shortcuts
                .recording
                .map_or((shortcuts.state, shortcuts.dismissed), |lease| {
                    (lease.state_before, lease.dismissed_before)
                });
            (
                shortcuts.generation + 1,
                state_before,
                dismissed_before,
                shortcuts.worker.take().or_else(take_closing_session),
            )
        } else {
            (1, None, false, take_closing_session())
        };
    let requested = requests(&store::hotkeys_raw());
    let screenshots = if bound_with_stop(dismissed_before) {
        requested.clone()
    } else {
        Vec::new()
    };
    cx.set_global(WaylandShortcuts {
        generation,
        state: state_before,
        requested,
        cancel: None,
        worker: None,
        recording: Some(RecordingLease {
            state_before,
            dismissed_before,
            approved: false,
        }),
        dismissed: dismissed_before,
    });
    RecordingHold {
        screenshots,
        idle_session,
    }
}

pub(crate) fn recording_approved(screenshots: usize, cx: &mut App) {
    if !cx.has_global::<WaylandShortcuts>() {
        return;
    }
    let shortcuts = cx.global_mut::<WaylandShortcuts>();
    if let Some(lease) = shortcuts.recording.as_mut()
        && screenshots > 0
        && screenshots >= shortcuts.requested.len()
    {
        lease.approved = true;
        shortcuts.state = Some(State::Ready);
    }
}

/// The recording's session is closed: the screenshot shortcuts go back to a
/// session of their own.
pub(crate) fn release_from_recording(cx: &mut App) {
    let Some(lease) = cx
        .try_global::<WaylandShortcuts>()
        .and_then(|shortcuts| shortcuts.recording)
    else {
        return;
    };
    let requested = requests(&store::hotkeys_raw());
    let paused = crate::hotkeys::is_paused(cx);
    if !paused
        && rebinds_after_recording(lease.state_before, lease.dismissed_before, lease.approved)
    {
        cx.global_mut::<WaylandShortcuts>().recording = None;
        start(requested, cx);
        return;
    }
    let shortcuts = cx.global_mut::<WaylandShortcuts>();
    shortcuts.generation += 1;
    shortcuts.recording = None;
    if paused {
        // The Shortcuts page is recording a combo; its resume binds the set.
        shortcuts.requested.clear();
        shortcuts.state = None;
    } else {
        shortcuts.state = (!requested.is_empty()).then_some(State::Declined);
        shortcuts.dismissed = lease.dismissed_before;
        shortcuts.requested = requested;
    }
    cx.refresh_windows();
}

/// A set the user dismissed is not asked for again with Stop: the dialog
/// would then come back on every recording, even with Stop already stored.
fn bound_with_stop(dismissed: bool) -> bool {
    !dismissed
}

/// A set the user dismissed stays dismissed until "Approve shortcuts", as
/// without a recording; any other set is bound again, and GNOME does not ask
/// for shortcuts it already stores.
fn rebinds_after_recording(state_before: Option<State>, dismissed: bool, approved: bool) -> bool {
    approved || !(dismissed || state_before == Some(State::Pending))
}

/// While a recording's session holds the screenshot shortcuts, the Shortcuts
/// page cannot take a combo (the desktop keeps the grabs), as with the X11
/// Stop key.
pub(crate) fn held_by_recording(cx: &App) -> bool {
    cx.try_global::<WaylandShortcuts>()
        .is_some_and(|shortcuts| shortcuts.recording.is_some())
}

pub(crate) fn activated_by_recording(id: &str, cx: &mut App) {
    // The recording's bind is fixed when it starts; a shortcut removed since
    // then must not fire.
    if held_by_recording(cx)
        && requests(&store::hotkeys_raw())
            .iter()
            .any(|request| request.id == id)
    {
        activate(id, cx);
    }
}

fn activate(id: &str, cx: &mut App) {
    // A combo being recorded on the Shortcuts page is that page's.
    if crate::hotkeys::is_paused(cx) {
        return;
    }
    match action_for(id) {
        Some(action) => {
            tracing::info!(%id, "screenshot shortcut from the desktop");
            crate::hotkeys::dispatch_now(action, cx);
        }
        None => tracing::warn!(%id, "the desktop activated an unknown shortcut"),
    }
}

/// Cap's own Stop id reaches here only from the idle session, where no
/// recording owns it: it stands for a Stop shortcut on the same combo.
fn action_for(id: &str) -> Option<HotkeyAction> {
    if id == crate::hotkeys::RECORDING_STOP_SHORTCUT_ID {
        return Some(HotkeyAction::StopRecording);
    }
    HotkeyAction::from_store_key(id)
}

/// Lets go of the desktop's shortcuts while the Shortcuts page records a
/// combo, so pressing one reaches the page; the `hotkeys` resume registers
/// them again through [`sync`].
pub fn suspend(cx: &mut App) {
    if !cx.has_global::<WaylandShortcuts>() {
        return;
    }
    let shortcuts = cx.global_mut::<WaylandShortcuts>();
    shortcuts.generation += 1;
    shortcuts.requested.clear();
    shortcuts.state = None;
    if let Some(cancel) = shortcuts.cancel.take() {
        let _ = cancel.send(());
    }
}

/// The Shortcuts page's "Approve shortcuts" after the dialog was dismissed.
pub fn ask_again(cx: &mut App) {
    if !crate::app_windows::uses_wayland()
        || cx
            .try_global::<WaylandShortcuts>()
            .is_some_and(|shortcuts| shortcuts.recording.is_some())
    {
        return;
    }
    start(requests(&store::hotkeys_raw()), cx);
}

/// A screenshot session that was still closing when the recording waiting
/// on it was cancelled or gave up. The next screenshot session waits for it,
/// so two sessions never hold the same shortcuts.
static CLOSING_SESSION: std::sync::Mutex<Option<tokio::task::JoinHandle<bool>>> =
    std::sync::Mutex::new(None);

pub(crate) fn hand_back_closing_session(session: tokio::task::JoinHandle<bool>) {
    if let Ok(mut closing) = CLOSING_SESSION.lock() {
        *closing = Some(session);
    }
}

pub(crate) fn take_closing_session() -> Option<tokio::task::JoinHandle<bool>> {
    CLOSING_SESSION
        .lock()
        .ok()
        .and_then(|mut closing| closing.take())
}

fn start(requested: Vec<Request>, cx: &mut App) {
    let generation = cx
        .try_global::<WaylandShortcuts>()
        .map_or(1, |shortcuts| shortcuts.generation + 1);
    if cx.has_global::<WaylandShortcuts>()
        && let Some(cancel) = cx.global_mut::<WaylandShortcuts>().cancel.take()
    {
        let _ = cancel.send(());
    }
    if requested.is_empty() {
        cx.set_global(WaylandShortcuts {
            generation,
            state: None,
            requested,
            cancel: None,
            worker: None,
            recording: None,
            dismissed: false,
        });
        return;
    }
    let (cancel, cancelled) = flume::bounded(1);
    let (events, received) = flume::unbounded();
    tracing::info!(
        count = requested.len(),
        "registering screenshot shortcuts with the desktop"
    );
    let worker = gpui_tokio::Tokio::handle(cx).spawn(run(
        requested.clone(),
        take_closing_session(),
        cancelled,
        events,
    ));
    cx.set_global(WaylandShortcuts {
        generation,
        state: Some(State::Pending),
        requested,
        cancel: Some(cancel),
        worker: Some(worker),
        recording: None,
        dismissed: false,
    });
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        while let Ok(event) = received.recv_async().await {
            cx.update(|cx| handle(generation, event, cx));
        }
    })
    .detach();
}

fn handle(generation: u64, event: Event, cx: &mut App) {
    let Some(requested) = cx
        .try_global::<WaylandShortcuts>()
        .filter(|shortcuts| shortcuts.generation == generation)
        .map(|shortcuts| shortcuts.requested.len())
    else {
        return;
    };
    let dismissed = matches!(event, Event::Declined);
    let state = match event {
        Event::Activated(id) => {
            activate(&id, cx);
            return;
        }
        Event::Ready(granted) if granted >= requested => {
            tracing::info!(
                granted,
                requested,
                "screenshot shortcuts approved by the desktop"
            );
            State::Ready
        }
        Event::Ready(granted) => {
            tracing::info!(
                granted,
                requested,
                "the desktop approved only some screenshot shortcuts"
            );
            State::Declined
        }
        Event::Declined => {
            tracing::info!("screenshot shortcuts were not approved");
            State::Declined
        }
        Event::Unavailable(error) => {
            tracing::info!(%error, "screenshot shortcuts stay with the X11 grabs only");
            State::Unavailable
        }
    };
    if cx.has_global::<WaylandShortcuts>() {
        let shortcuts = cx.global_mut::<WaylandShortcuts>();
        shortcuts.state = Some(state);
        shortcuts.dismissed = dismissed;
    }
    cx.refresh_windows();
}

fn requests(stored: &serde_json::Map<String, serde_json::Value>) -> Vec<Request> {
    let mut requested: Vec<Request> = stored
        .iter()
        .filter_map(|(key, value)| {
            let action = HotkeyAction::from_store_key(key)?;
            if !registers_with_desktop(action) {
                return None;
            }
            let binding = store::hotkey_from_value(value)?;
            let trigger = portal_trigger(&binding);
            // Cap's own Stop shortcut asks for this combo in the same bind, so
            // a Stop shortcut on it rides on that one registration.
            let id = if action == HotkeyAction::StopRecording
                && trigger.as_deref() == Some(crate::hotkeys::RECORDING_STOP_TRIGGER)
            {
                crate::hotkeys::RECORDING_STOP_SHORTCUT_ID
            } else {
                action.store_key()
            };
            Some(Request {
                id,
                description: crate::settings_pages::shortcut_label(action.store_key()),
                trigger,
            })
        })
        .collect();
    requested.sort_by_key(|request| request.id);
    requested.dedup_by_key(|request| request.id);
    requested
}

/// The shortcuts this platform can act on from any app. The marker and
/// drawing shortcuts are left to the recording's own X11 grabs: they exist
/// only while a recording runs, and a desktop shortcut would hold their combo
/// all the time (and ask a new install to approve the default marker).
fn registers_with_desktop(action: HotkeyAction) -> bool {
    match action {
        HotkeyAction::StartRecording
        | HotkeyAction::StartStudioRecording
        | HotkeyAction::StartInstantRecording
        | HotkeyAction::StopRecording
        | HotkeyAction::RestartRecording
        | HotkeyAction::TogglePauseRecording
        | HotkeyAction::CycleRecordingMode
        | HotkeyAction::OpenRecordingPicker
        | HotkeyAction::OpenRecordingPickerDisplay
        | HotkeyAction::OpenRecordingPickerWindow
        | HotkeyAction::OpenRecordingPickerArea
        | HotkeyAction::ToggleMeetingNotes
        | HotkeyAction::OpenMeetingNotes
        | HotkeyAction::NewNote
        | HotkeyAction::ScreenshotDisplay
        | HotkeyAction::ScreenshotWindow
        | HotkeyAction::ScreenshotArea => true,
        HotkeyAction::Shot(shot) => {
            shot.supported()
                && (shot != crate::screenshot_entry::ShotAction::Text
                    || crate::text_capture::SUPPORTED)
        }
        HotkeyAction::CaptureTextWithLineBreaks | HotkeyAction::CaptureTextWithoutLineBreaks => {
            crate::text_capture::SUPPORTED
        }
        HotkeyAction::PinLastScreenshot
        | HotkeyAction::TogglePinsVisibility
        | HotkeyAction::CloseAllPins => crate::pinned_screenshots::SUPPORTED,
        HotkeyAction::AddRecordingMarker | HotkeyAction::ToggleDrawing => false,
    }
}

/// A store combo (`KeyboardEvent.code` plus modifiers) in the shortcut
/// syntax the portal takes: modifiers, then the key's XKB name, joined with
/// `+`. A key without an XKB name here is offered without a default, and the
/// desktop's dialog lets the user pick one.
fn portal_trigger(binding: &store::Hotkey) -> Option<String> {
    let key = xkb_key_name(&binding.code)?;
    let mut trigger = String::new();
    for (held, name) in [
        (binding.ctrl, "CTRL"),
        (binding.alt, "ALT"),
        (binding.shift, "SHIFT"),
        (binding.meta, "LOGO"),
    ] {
        if held {
            trigger.push_str(name);
            trigger.push('+');
        }
    }
    trigger.push_str(&key);
    Some(trigger)
}

fn xkb_key_name(code: &str) -> Option<String> {
    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
        && letter.chars().all(|c| c.is_ascii_uppercase())
    {
        return Some(letter.to_ascii_lowercase());
    }
    if let Some(digit) = code.strip_prefix("Digit")
        && digit.len() == 1
        && digit.chars().all(|c| c.is_ascii_digit())
    {
        return Some(digit.to_owned());
    }
    if let Some(number) = code.strip_prefix('F')
        && number.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
    {
        return Some(code.to_owned());
    }
    let name = match code {
        "Space" => "space",
        "Enter" => "Return",
        "Escape" => "Escape",
        "Tab" => "Tab",
        "Backspace" => "BackSpace",
        "Delete" => "Delete",
        "Insert" => "Insert",
        "Home" => "Home",
        "End" => "End",
        "PageUp" => "Page_Up",
        "PageDown" => "Page_Down",
        "ArrowUp" => "Up",
        "ArrowDown" => "Down",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        "PrintScreen" => "Print",
        "Minus" => "minus",
        "Equal" => "equal",
        "BracketLeft" => "bracketleft",
        "BracketRight" => "bracketright",
        "Backslash" => "backslash",
        "Semicolon" => "semicolon",
        "Quote" => "apostrophe",
        "Backquote" => "grave",
        "Comma" => "comma",
        "Period" => "period",
        "Slash" => "slash",
        _ => return None,
    };
    Some(name.to_owned())
}

/// How many of the screenshot shortcuts are among `ids`; Stop is not one.
fn granted<'a>(requested: &[Request], ids: impl IntoIterator<Item = &'a str>) -> usize {
    ids.into_iter()
        .filter(|id| requested.iter().any(|request| request.id == *id))
        .count()
}

/// Returns whether the session is closed (or was never opened), which a
/// recording waits for before it binds the same shortcuts.
async fn run(
    requested: Vec<Request>,
    closing: Option<tokio::task::JoinHandle<bool>>,
    cancel: flume::Receiver<()>,
    events: flume::Sender<Event>,
) -> bool {
    if let Some(closing) = closing {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(8), closing).await;
    }
    let (outcome, closed) = bind(&requested, &cancel, &events).await;
    if let Err(error) = outcome {
        let _ = events.send(Event::Unavailable(format!("{error:#}")));
    }
    closed
}

async fn bind(
    requested: &[Request],
    cancel: &flume::Receiver<()>,
    events: &flume::Sender<Event>,
) -> (anyhow::Result<()>, bool) {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;
    use std::time::Duration;

    let opened = async {
        let portal = tokio::time::timeout(Duration::from_secs(5), GlobalShortcuts::new()).await??;
        tokio::time::timeout(
            Duration::from_secs(5),
            portal.get_property::<u32>("version"),
        )
        .await??;
        let session =
            tokio::time::timeout(Duration::from_secs(5), portal.create_session()).await??;
        anyhow::Ok((portal, session))
    }
    .await;
    let (portal, session) = match opened {
        Ok(opened) => opened,
        Err(error) => return (Err(error), true),
    };
    let outcome = async {
        let session_path = serde_json::to_value(&session)?
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Invalid shortcut session identity"))?
            .to_owned();
        let activated = portal.receive_activated().await?;
        let changed = portal.receive_shortcuts_changed().await?;
        let closed = session.receive_closed().await?;
        futures_util::pin_mut!(activated, changed, closed);
        let shortcuts: Vec<NewShortcut> = crate::hotkeys::portal_bind(requested)
            .iter()
            .map(|(id, description, trigger)| {
                NewShortcut::new(*id, *description).preferred_trigger(*trigger)
            })
            .collect();
        // No time limit: the desktop's dialog waits on the user.
        let response = tokio::select! {
            _ = cancel.recv_async() => return Ok(()),
            response = portal.bind_shortcuts(&session, &shortcuts, None) => response?.response(),
        };
        match response {
            Ok(bound) => {
                for shortcut in bound.shortcuts() {
                    tracing::info!(
                        id = shortcut.id(),
                        trigger = shortcut.trigger_description(),
                        "screenshot shortcut bound by the desktop"
                    );
                }
                events.send(Event::Ready(granted(
                    requested,
                    bound.shortcuts().iter().map(|shortcut| shortcut.id()),
                )))?
            }
            Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => {
                events.send(Event::Declined)?;
                let _ = cancel.recv_async().await;
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        }
        loop {
            tokio::select! {
                biased;
                _ = cancel.recv_async() => return Ok(()),
                event = activated.next() => {
                    let event = event.ok_or_else(|| anyhow::anyhow!("Shortcut activation stream closed"))?;
                    if event.session_handle().as_str() == session_path
                        && requested.iter().any(|request| request.id == event.shortcut_id())
                    {
                        events.send(Event::Activated(event.shortcut_id().to_owned()))?;
                    }
                }
                event = changed.next() => {
                    let event = event.ok_or_else(|| anyhow::anyhow!("Shortcut change stream closed"))?;
                    if event.session_handle().as_str() == session_path {
                        events.send(Event::Ready(granted(
                            requested,
                            event.shortcuts().iter().map(|shortcut| shortcut.id()),
                        )))?;
                    }
                }
                _ = closed.next() => anyhow::bail!("The desktop closed the shortcut session"),
            }
        }
    }
    .await;
    let session_closed = match tokio::time::timeout(Duration::from_secs(3), session.close()).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::warn!(%error, "closing the screenshot shortcut session failed");
            false
        }
        Err(error) => {
            tracing::warn!(%error, "closing the screenshot shortcut session timed out");
            false
        }
    };
    (outcome, session_closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(code: &str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> store::Hotkey {
        store::Hotkey {
            code: code.into(),
            meta,
            ctrl,
            alt,
            shift,
        }
    }

    #[test]
    fn store_combos_become_portal_triggers() {
        assert_eq!(
            portal_trigger(&binding("Digit4", true, false, true, false)).as_deref(),
            Some("CTRL+SHIFT+4")
        );
        assert_eq!(
            portal_trigger(&binding("KeyA", true, true, false, false)).as_deref(),
            Some("CTRL+ALT+a")
        );
        assert_eq!(
            portal_trigger(&binding("PrintScreen", false, false, false, false)).as_deref(),
            Some("Print")
        );
        assert_eq!(
            portal_trigger(&binding("F12", false, false, true, true)).as_deref(),
            Some("SHIFT+LOGO+F12")
        );
        assert_eq!(
            portal_trigger(&binding("Quote", false, true, false, false)).as_deref(),
            Some("ALT+apostrophe")
        );
    }

    #[test]
    fn keys_without_a_known_name_are_offered_without_a_default() {
        assert_eq!(portal_trigger(&binding("Numpad5", true, false, false, false)), None);
        assert_eq!(portal_trigger(&binding("KeyAB", true, false, false, false)), None);
        assert_eq!(portal_trigger(&binding("F25", true, false, false, false)), None);
        assert_eq!(portal_trigger(&binding("", true, false, false, false)), None);
    }

    /// On macOS every Cap shortcut works from any app, so on Wayland the
    /// recording and Notes shortcuts go to the desktop with the screenshot
    /// ones, in the same bind.
    #[test]
    fn recording_and_notes_shortcuts_are_registered_with_the_desktop() {
        let combo = |code: &str| {
            serde_json::json!({"code": code, "meta": false, "ctrl": true, "alt": true, "shift": false})
        };
        let stored = serde_json::json!({
            "screenshotArea": combo("Digit4"),
            "startRecording": combo("KeyR"),
            "startStudioRecording": combo("KeyS"),
            "startInstantRecording": combo("KeyI"),
            "stopRecording": combo("KeyE"),
            "restartRecording": combo("KeyT"),
            "togglePauseRecording": combo("KeyP"),
            "cycleRecordingMode": combo("KeyC"),
            "openRecordingPicker": combo("KeyO"),
            "openRecordingPickerDisplay": combo("KeyD"),
            "openRecordingPickerWindow": combo("KeyW"),
            "openRecordingPickerArea": combo("KeyA"),
            "toggleMeetingNotes": combo("KeyN"),
            "openMeetingNotes": combo("KeyY"),
            "newNote": combo("KeyU"),
            "someFutureAction": combo("KeyF")
        });
        let requested = requests(stored.as_object().unwrap());
        let ids: Vec<_> = requested.iter().map(|request| request.id).collect();
        assert_eq!(
            ids,
            [
                "cycleRecordingMode",
                "newNote",
                "openMeetingNotes",
                "openRecordingPicker",
                "openRecordingPickerArea",
                "openRecordingPickerDisplay",
                "openRecordingPickerWindow",
                "restartRecording",
                "screenshotArea",
                "startInstantRecording",
                "startRecording",
                "startStudioRecording",
                "stopRecording",
                "toggleMeetingNotes",
                "togglePauseRecording",
            ]
        );
        let start = requested
            .iter()
            .find(|request| request.id == "startRecording")
            .unwrap();
        assert_eq!(start.trigger.as_deref(), Some("CTRL+ALT+r"));
        assert!(requested.iter().all(|request| !request.description.is_empty()));
    }

    /// The shortcuts a new install gets on its own (the marker and drawing
    /// defaults) exist only while a recording runs and stay off the desktop,
    /// which would hold their combos all the time. With nothing else set
    /// nothing is asked of the desktop and no approval dialog opens.
    #[test]
    fn a_new_install_asks_the_desktop_for_nothing() {
        assert!(requests(&serde_json::Map::new()).is_empty());
        let stored = serde_json::json!({
            "addRecordingMarker": {"code": "KeyM", "meta": false, "ctrl": true, "alt": true, "shift": false},
            "toggleDrawing": {"code": "KeyD", "meta": false, "ctrl": true, "alt": true, "shift": false}
        });
        assert!(requests(stored.as_object().unwrap()).is_empty());
    }

    /// A Stop shortcut on Cap's own Stop combo rides on Cap's Stop
    /// registration: one bind never asks for the same combo twice.
    #[test]
    fn a_stop_shortcut_on_the_stop_combo_is_asked_for_once() {
        let stored = serde_json::json!({
            "stopRecording": {"code": "F9", "meta": false, "ctrl": true, "alt": false, "shift": true},
            "togglePauseRecording": {"code": "F10", "meta": false, "ctrl": true, "alt": false, "shift": true}
        });
        let requested = requests(stored.as_object().unwrap());
        let ids: Vec<_> = requested.iter().map(|request| request.id).collect();
        assert_eq!(ids, ["cap-recording-stop", "togglePauseRecording"]);
        let bind = crate::hotkeys::portal_bind(&requested);
        let triggers: Vec<_> = bind.iter().map(|(_, _, trigger)| *trigger).collect();
        assert_eq!(triggers, [Some("CTRL+SHIFT+F9"), Some("CTRL+SHIFT+F10")]);
    }

    /// With no clean capture holding it (a window, camera-only or audio-only
    /// recording), Cap's Stop combo still stops the recording when it is
    /// also the Stop shortcut, and that shortcut alone opens a session.
    #[test]
    fn a_stop_shortcut_on_the_stop_combo_stops_any_recording() {
        let stored = serde_json::json!({
            "stopRecording": {"code": "F9", "meta": false, "ctrl": true, "alt": false, "shift": true}
        });
        let requested = requests(stored.as_object().unwrap());
        assert_eq!(requested.len(), 1);
        assert_eq!(
            action_for(requested[0].id),
            Some(HotkeyAction::StopRecording)
        );
        assert_eq!(
            action_for("screenshotDisplay"),
            Some(HotkeyAction::ScreenshotDisplay)
        );
        assert_eq!(action_for("someFutureAction"), None);
    }

    /// GNOME keeps only the shortcuts of the last bind, so the idle
    /// session and a recording's session must ask for the same whole set.
    #[test]
    fn every_bind_asks_for_stop_and_every_other_shortcut() {
        let stored = serde_json::json!({
            "screenshotArea": {"code": "Digit4", "meta": false, "ctrl": true, "alt": false, "shift": true},
            "screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true},
            "stopRecording": {"code": "KeyS", "meta": false, "ctrl": true, "alt": false, "shift": true}
        });
        let idle = requests(stored.as_object().unwrap());
        let recording = crate::hotkeys::portal_bind(&idle);
        let ids: Vec<_> = recording.iter().map(|(id, _, _)| *id).collect();
        assert_eq!(
            ids,
            [
                "cap-recording-stop",
                "screenshotArea",
                "screenshotDisplay",
                "stopRecording"
            ]
        );
        assert_eq!(recording[0].2, Some("CTRL+SHIFT+F9"));
        assert_eq!(recording[1].2, Some("CTRL+SHIFT+4"));
        assert!(idle.iter().all(|request| ids.contains(&request.id)));
    }

    #[test]
    fn only_hyprland_binds_the_keys_in_its_config() {
        assert!(is_hyprland("Hyprland"));
        assert!(is_hyprland("hyprland"));
        assert!(!is_hyprland("ubuntu:GNOME"));
        assert!(!is_hyprland("KDE"));
        assert!(!is_hyprland("sway"));
        assert!(!is_hyprland("niri"));
        assert!(!is_hyprland(""));
    }

    #[test]
    fn stop_does_not_count_as_an_approved_screenshot_shortcut() {
        let stored = serde_json::json!({
            "screenshotArea": {"code": "Digit4", "meta": false, "ctrl": true, "alt": false, "shift": true},
            "screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true}
        });
        let requested = requests(stored.as_object().unwrap());
        assert_eq!(granted(&requested, ["cap-recording-stop", "screenshotArea"]), 1);
        assert_eq!(
            granted(
                &requested,
                ["cap-recording-stop", "screenshotArea", "screenshotDisplay"]
            ),
            2
        );
    }

    #[test]
    fn with_no_screenshot_shortcut_only_stop_is_bound() {
        let recording = crate::hotkeys::portal_bind(&[]);
        let ids: Vec<_> = recording.iter().map(|(id, _, _)| *id).collect();
        assert_eq!(ids, ["cap-recording-stop"]);
    }

    #[test]
    fn a_dismissed_set_is_not_bundled_into_the_recording_dialog() {
        assert!(!bound_with_stop(true));
        assert!(bound_with_stop(false));
    }

    #[test]
    fn a_dismissed_set_is_not_asked_for_again_after_a_recording() {
        assert!(rebinds_after_recording(Some(State::Ready), false, false));
        assert!(rebinds_after_recording(None, false, false));
        assert!(rebinds_after_recording(
            Some(State::Unavailable),
            false,
            false
        ));
        assert!(!rebinds_after_recording(Some(State::Declined), true, false));
        assert!(!rebinds_after_recording(Some(State::Pending), false, false));
        assert!(rebinds_after_recording(Some(State::Declined), true, true));
        assert!(rebinds_after_recording(Some(State::Pending), false, true));
    }

    /// `Declined` also means the desktop approved only some of the set; those
    /// working shortcuts stay with the recording and are bound again after it.
    #[test]
    fn a_partly_approved_set_is_kept_through_a_recording() {
        assert!(bound_with_stop(false));
        assert!(rebinds_after_recording(Some(State::Declined), false, false));
    }
}
