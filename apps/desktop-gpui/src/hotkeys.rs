//! Global hotkeys -- `apps/desktop/src-tauri/src/hotkeys.rs`, natively.
//!
//! The Tauri app registers the store's bindings through
//! `tauri_plugin_global_shortcut`, which wraps the `global-hotkey` crate;
//! this module uses that crate directly at the same pin, so the platform
//! mapping from the store's W3C `KeyboardEvent.code` strings to Carbon
//! virtual keycodes is the exact code path the shipping app runs. Bindings
//! live in the shared store (`hotkeys.hotkeys`, see `store::hotkeys_raw`),
//! and the settings Shortcuts page's commit calls [`reload`] where the Tauri
//! page calls `commands.setHotkey`.
//!
//! The overlay's global Escape stays on its own Carbon registration
//! (`platform::register_escape_hotkey`) exactly as it is separate in the
//! Tauri app (`target_select_overlay.rs`, not a `HotkeyAction`). The Tauri
//! handler's `OnEscapePress` emit only ever reaches that overlay too -- its
//! sole listener is `target-select-overlay.tsx` -- so the native registration
//! covers the whole behaviour.

use std::str::FromStr as _;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use gpui::{App, Global, PromptButton, PromptLevel};

use crate::{
    app_windows,
    i18n::tr,
    main_window::{Mode, RecordingStartPermit, TargetType},
    session::{Phase, RecordingSession},
    store,
};

/// `HotkeyAction` (`hotkeys.rs:52-71` over there); the variants are the
/// camelCase store keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    StartRecording,
    StartStudioRecording,
    StartInstantRecording,
    StopRecording,
    RestartRecording,
    TogglePauseRecording,
    CycleRecordingMode,
    OpenRecordingPicker,
    OpenRecordingPickerDisplay,
    OpenRecordingPickerWindow,
    OpenRecordingPickerArea,
    ScreenshotDisplay,
    ScreenshotWindow,
    ScreenshotArea,
    AddRecordingMarker,
    ToggleDrawing,
    ToggleMeetingNotes,
    OpenMeetingNotes,
    NewNote,
    /// The screenshot slots added after the three above, keyed by
    /// `screenshot_entry::ShotAction::store_key`.
    Shot(crate::screenshot_entry::ShotAction),
    CaptureTextWithLineBreaks,
    CaptureTextWithoutLineBreaks,
    PinLastScreenshot,
    TogglePinsVisibility,
    CloseAllPins,
}

pub const MEETING_TOGGLE_HOTKEY: &str = "toggleMeetingNotes";
pub const MEETING_OPEN_HOTKEY: &str = "openMeetingNotes";
pub const NEW_NOTE_HOTKEY: &str = "newNote";
pub const CAPTURE_TEXT_WITH_LINE_BREAKS_HOTKEY: &str = "captureTextWithLineBreaks";
pub const CAPTURE_TEXT_WITHOUT_LINE_BREAKS_HOTKEY: &str = "captureTextWithoutLineBreaks";


const ACTION_KEYS: [(&str, HotkeyAction); 24] = [
    ("startRecording", HotkeyAction::StartRecording),
    ("startStudioRecording", HotkeyAction::StartStudioRecording),
    ("startInstantRecording", HotkeyAction::StartInstantRecording),
    ("stopRecording", HotkeyAction::StopRecording),
    ("restartRecording", HotkeyAction::RestartRecording),
    ("togglePauseRecording", HotkeyAction::TogglePauseRecording),
    ("cycleRecordingMode", HotkeyAction::CycleRecordingMode),
    ("openRecordingPicker", HotkeyAction::OpenRecordingPicker),
    (
        "openRecordingPickerDisplay",
        HotkeyAction::OpenRecordingPickerDisplay,
    ),
    (
        "openRecordingPickerWindow",
        HotkeyAction::OpenRecordingPickerWindow,
    ),
    (
        "openRecordingPickerArea",
        HotkeyAction::OpenRecordingPickerArea,
    ),
    ("screenshotDisplay", HotkeyAction::ScreenshotDisplay),
    ("screenshotWindow", HotkeyAction::ScreenshotWindow),
    ("screenshotArea", HotkeyAction::ScreenshotArea),
    (
        store::RECORDING_MARKER_HOTKEY,
        HotkeyAction::AddRecordingMarker,
    ),
    (store::DRAW_HOTKEY, HotkeyAction::ToggleDrawing),
    (MEETING_TOGGLE_HOTKEY, HotkeyAction::ToggleMeetingNotes),
    (MEETING_OPEN_HOTKEY, HotkeyAction::OpenMeetingNotes),
    (NEW_NOTE_HOTKEY, HotkeyAction::NewNote),
    (
        CAPTURE_TEXT_WITH_LINE_BREAKS_HOTKEY,
        HotkeyAction::CaptureTextWithLineBreaks,
    ),
    (
        CAPTURE_TEXT_WITHOUT_LINE_BREAKS_HOTKEY,
        HotkeyAction::CaptureTextWithoutLineBreaks,
    ),
    (
        crate::pinned_screenshots::PIN_LAST_HOTKEY,
        HotkeyAction::PinLastScreenshot,
    ),
    (
        crate::pinned_screenshots::TOGGLE_PINS_HOTKEY,
        HotkeyAction::TogglePinsVisibility,
    ),
    (
        crate::pinned_screenshots::CLOSE_ALL_PINS_HOTKEY,
        HotkeyAction::CloseAllPins,
    ),
];

impl HotkeyAction {
    /// `#[serde(other)] Other` over there: a newer app's action survives in
    /// the store and registers nothing here.
    pub(crate) fn from_store_key(key: &str) -> Option<Self> {
        ACTION_KEYS
            .iter()
            .find(|(stored, _)| *stored == key)
            .map(|(_, action)| *action)
            .or_else(|| crate::screenshot_entry::ShotAction::from_store_key(key).map(Self::Shot))
    }

    /// The shortcut behind a screenshot slot: the older three keep their
    /// own variants.
    pub(crate) fn for_shot(action: crate::screenshot_entry::ShotAction) -> Self {
        Self::from_store_key(action.store_key()).unwrap_or(Self::Shot(action))
    }

    pub(crate) fn store_key(self) -> &'static str {
        if let Self::Shot(action) = self {
            return action.store_key();
        }
        ACTION_KEYS
            .iter()
            .find(|(_, action)| *action == self)
            .map(|(key, _)| *key)
            .unwrap_or_default()
    }

    /// The marker shortcut registers only while a Studio recording runs, and
    /// the drawing one only while a recording that can be drawn on runs, so
    /// their combos are never taken from other apps the rest of the time.
    fn recording_scoped(self) -> bool {
        matches!(self, Self::AddRecordingMarker | Self::ToggleDrawing)
    }
}

/// What a shortcut does with the recording mode. Only the cycle shortcut
/// changes the mode selected in the main window; every other shortcut that
/// captures does so in its own mode, or the selected one, for that capture
/// only (#3597).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModePlan {
    Start(Mode),
    Picker(TargetType, Mode),
    Capture,
    Select(Mode),
    Unrelated,
}

pub(crate) fn mode_plan(action: HotkeyAction, selected: Mode) -> ModePlan {
    match action {
        HotkeyAction::StartRecording => ModePlan::Start(selected),
        HotkeyAction::StartStudioRecording => ModePlan::Start(Mode::Studio),
        HotkeyAction::StartInstantRecording => ModePlan::Start(Mode::Instant),
        HotkeyAction::OpenRecordingPickerDisplay => {
            ModePlan::Picker(TargetType::Display, selected.for_recording())
        }
        HotkeyAction::OpenRecordingPickerWindow => {
            ModePlan::Picker(TargetType::Window, selected.for_recording())
        }
        HotkeyAction::OpenRecordingPickerArea => {
            ModePlan::Picker(TargetType::Area, selected.for_recording())
        }
        HotkeyAction::ScreenshotArea => ModePlan::Picker(TargetType::Area, Mode::Screenshot),
        HotkeyAction::ScreenshotWindow => ModePlan::Picker(TargetType::Window, Mode::Screenshot),
        HotkeyAction::ScreenshotDisplay
        | HotkeyAction::Shot(_) => ModePlan::Capture,
        HotkeyAction::CycleRecordingMode => ModePlan::Select(match selected {
            Mode::Studio => Mode::Instant,
            Mode::Instant => Mode::Screenshot,
            Mode::Screenshot => Mode::Studio,
        }),
        HotkeyAction::StopRecording
        | HotkeyAction::RestartRecording
        | HotkeyAction::TogglePauseRecording
        | HotkeyAction::OpenRecordingPicker
        | HotkeyAction::AddRecordingMarker
        | HotkeyAction::ToggleDrawing
        | HotkeyAction::ToggleMeetingNotes
        | HotkeyAction::OpenMeetingNotes
        | HotkeyAction::NewNote
        | HotkeyAction::CaptureTextWithLineBreaks
        | HotkeyAction::CaptureTextWithoutLineBreaks
        | HotkeyAction::PinLastScreenshot
        | HotkeyAction::TogglePinsVisibility
        | HotkeyAction::CloseAllPins => ModePlan::Unrelated,
    }
}

/// Which recording-scoped shortcuts the live recording can use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordingScopes {
    pub markers: bool,
    pub drawing: bool,
}

struct Hotkeys {
    /// Only alive while something is registered: on X11 the manager owns a
    /// thread that polls the server every 50ms whether or not any key is
    /// grabbed.
    manager: Option<GlobalHotKeyManager>,
    bindings: Vec<(HotKey, HotkeyAction)>,
    /// Bindings the OS refused, usually because macOS or another app already
    /// owns the combo. The Shortcuts page flags these rows.
    unavailable: Vec<HotkeyAction>,
    /// Set while the Shortcuts page records a new combo: a registered combo
    /// would otherwise fire its action instead of reaching the page.
    paused: bool,
    /// The [`HotkeyAction::recording_scoped`] bindings the live recording
    /// has registered.
    recording_scopes: RecordingScopes,
    /// Combos another feature holds for a moment, such as the screenshot
    /// card's keys while the pointer is over it (see [`hold`]). They share
    /// this manager: a second one cannot register on macOS while this one is
    /// alive.
    held: Vec<HotKey>,
    #[cfg(target_os = "linux")]
    capture_stop: Option<HotKey>,
}

impl Global for Hotkeys {}

impl Hotkeys {
    fn manager(&mut self) -> Result<&GlobalHotKeyManager, String> {
        match &mut self.manager {
            Some(manager) => Ok(manager),
            slot @ None => {
                Ok(slot.insert(GlobalHotKeyManager::new().map_err(|error| error.to_string())?))
            }
        }
    }

    fn idle(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.capture_stop.is_some() {
            return false;
        }
        self.bindings.is_empty() && self.held.is_empty()
    }

    fn release_idle_manager(&mut self) {
        if self.idle() {
            self.manager = None;
        }
    }
}

/// Register the store's bindings (on the main thread, where the manager
/// installs the Carbon event handler) and start the drain. The handler callback
/// fires on the OS event seam, so it only forwards into a channel; the gpui
/// task dispatches with a clean borrow -- the tray-channel discipline.
pub fn init(cx: &mut App) {
    cx.set_global(Hotkeys {
        manager: None,
        bindings: Vec::new(),
        unavailable: Vec::new(),
        paused: false,
        recording_scopes: RecordingScopes::default(),
        held: Vec::new(),
        #[cfg(target_os = "linux")]
        capture_stop: None,
    });
    store::seed_recording_marker_hotkey();
    store::seed_draw_hotkey();
    register_from_store(cx);

    // The press instant is taken on the OS callback, before the hop to the
    // main thread, so a recording marker lands where the key went down.
    let (tx, rx) = flume::unbounded::<(GlobalHotKeyEvent, std::time::Instant)>();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        let _ = tx.send((event, std::time::Instant::now()));
    }));
    cx.spawn(async move |cx| {
        while let Ok((event, pressed_at)) = rx.recv_async().await {
            #[cfg(target_os = "linux")]
            if cx.update(|cx| {
                if cx
                    .global::<Hotkeys>()
                    .capture_stop
                    .is_some_and(|key| key.id() == event.id())
                {
                    app_windows::handle_clean_capture_shortcut(event.state, cx);
                    true
                } else {
                    false
                }
            }) {
                continue;
            }
            // The screenshot card's keys, held only while the pointer is
            // over a card.
            let pressed = event.state == HotKeyState::Pressed;
            if cx.update(|cx| crate::screenshot_card::hotkey_event(event.id(), pressed, cx)) {
                continue;
            }
            // Pressed only, like the Tauri handler (`hotkeys.rs:183-185`).
            if event.state == HotKeyState::Pressed {
                cx.update(|cx| dispatch_id(event.id(), pressed_at, cx));
            }
        }
    })
    .detach();
}

/// Registers the recording-scoped bindings the live recording can use and
/// releases the rest. Leaves every other registration alone, so a press of
/// another shortcut at that moment still lands.
pub fn set_recording_scopes(scopes: RecordingScopes, cx: &mut App) {
    if !cx.has_global::<Hotkeys>() || cx.global::<Hotkeys>().recording_scopes == scopes {
        return;
    }
    cx.global_mut::<Hotkeys>().recording_scopes = scopes;
    if cx.global::<Hotkeys>().paused {
        return;
    }
    unregister_scoped(cx);
    register_scoped_from_store(cx);
    crate::tray::refresh_menu(cx);
}

/// Registers `keys` for as long as another feature needs them, through the
/// one manager the store's shortcuts use. A combo one of those shortcuts
/// already owns, or one the OS refuses, is left out. Returns the combos now
/// held; nothing while the Shortcuts page is recording a combo.
pub fn hold(keys: &[HotKey], cx: &mut App) -> Vec<HotKey> {
    if !cx.has_global::<Hotkeys>() || cx.global::<Hotkeys>().paused {
        return Vec::new();
    }
    let hotkeys = cx.global_mut::<Hotkeys>();
    let mut held = Vec::new();
    for key in keys {
        let taken = hotkeys
            .bindings
            .iter()
            .any(|(existing, _)| existing.id() == key.id())
            || hotkeys.held.iter().any(|existing| existing.id() == key.id());
        if taken {
            continue;
        }
        match hotkeys
            .manager()
            .and_then(|manager| manager.register(*key).map_err(|error| error.to_string()))
        {
            Ok(()) => {
                hotkeys.held.push(*key);
                held.push(*key);
            }
            Err(error) => tracing::debug!(id = key.id(), "held hotkey not registered: {error}"),
        }
    }
    hotkeys.release_idle_manager();
    held
}

/// Lets go of combos [`hold`] registered.
pub fn release(keys: &[HotKey], cx: &mut App) {
    if !cx.has_global::<Hotkeys>() {
        return;
    }
    let hotkeys = cx.global_mut::<Hotkeys>();
    let mine: Vec<HotKey> = keys
        .iter()
        .filter(|key| hotkeys.held.iter().any(|held| held.id() == key.id()))
        .copied()
        .collect();
    if mine.is_empty() {
        return;
    }
    if let Some(manager) = &hotkeys.manager
        && let Err(error) = manager.unregister_all(&mine)
    {
        tracing::warn!("releasing held hotkeys failed: {error}");
    }
    hotkeys
        .held
        .retain(|held| !mine.iter().any(|key| key.id() == held.id()));
    hotkeys.release_idle_manager();
}

/// Re-read the store and swap every OS registration -- the settings page's
/// commit seam (`commands.setHotkey` re-registers over there).
pub fn reload(cx: &mut App) {
    if !cx.has_global::<Hotkeys>() || cx.global::<Hotkeys>().paused {
        return;
    }
    #[cfg(target_os = "linux")]
    if cx.global::<Hotkeys>().capture_stop.is_some() {
        return;
    }
    unregister_all(cx);
    register_from_store(cx);
}

/// Drop every OS registration while the Shortcuts page records a combo, so
/// pressing an already-bound combo reaches the page instead of firing.
/// Returns false when the bindings cannot be released: on Linux a recording's
/// temporary stop key holds the registrations until the recording ends.
pub fn pause(cx: &mut App) -> bool {
    if !cx.has_global::<Hotkeys>() || cx.global::<Hotkeys>().paused {
        return true;
    }
    if editing_blocked(cx) {
        return false;
    }
    unregister_all(cx);
    #[cfg(target_os = "linux")]
    crate::wayland_shortcuts::suspend(cx);
    let hotkeys = cx.global_mut::<Hotkeys>();
    hotkeys.paused = true;
    hotkeys.release_idle_manager();
    tracing::info!("global hotkeys paused while a shortcut is recorded");
    crate::tray::refresh_menu(cx);
    true
}

#[cfg(debug_assertions)]
pub fn is_initialized(cx: &App) -> bool {
    cx.has_global::<Hotkeys>()
}

pub fn is_paused(cx: &App) -> bool {
    cx.try_global::<Hotkeys>()
        .is_some_and(|hotkeys| hotkeys.paused)
}

pub fn editing_blocked(cx: &App) -> bool {
    #[cfg(target_os = "linux")]
    if cx
        .try_global::<Hotkeys>()
        .is_some_and(|hotkeys| hotkeys.capture_stop.is_some())
        || crate::wayland_shortcuts::held_by_recording(cx)
    {
        return true;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
    false
}

/// End a [`pause`] and register the store's bindings again. Returns whether
/// anything was paused; without a pause the registrations are left alone.
pub fn resume(cx: &mut App) -> bool {
    if !cx.has_global::<Hotkeys>() || !cx.global::<Hotkeys>().paused {
        return false;
    }
    cx.global_mut::<Hotkeys>().paused = false;
    reload(cx);
    true
}

/// The registered combo for an action, or `None` when nothing is bound. The
/// tray menu renders it as the row's accelerator.
pub(crate) fn accelerator(action: HotkeyAction, cx: &App) -> Option<HotKey> {
    cx.try_global::<Hotkeys>()?
        .bindings
        .iter()
        .find(|(_, bound)| *bound == action)
        .map(|(hotkey, _)| *hotkey)
}

/// Actions the OS registration currently carries, by store key. Empty before
/// `init` and while the Shortcuts page has the bindings paused.
pub fn registered_actions(cx: &App) -> Vec<&'static str> {
    cx.try_global::<Hotkeys>()
        .map(|hotkeys| {
            hotkeys
                .bindings
                .iter()
                .map(|(_, action)| action.store_key())
                .collect()
        })
        .unwrap_or_default()
}

pub fn unavailable_actions(cx: &App) -> Vec<&'static str> {
    cx.try_global::<Hotkeys>()
        .map(|hotkeys| {
            hotkeys
                .unavailable
                .iter()
                .map(|action| action.store_key())
                .collect()
        })
        .unwrap_or_default()
}

fn unregister_all(cx: &mut App) {
    let hotkeys = cx.global_mut::<Hotkeys>();
    // Two actions on one combo share one OS registration, so unregister each
    // combo once.
    let mut old: Vec<HotKey> = Vec::new();
    for (hotkey, _) in &hotkeys.bindings {
        if !old.iter().any(|existing| existing.id() == hotkey.id()) {
            old.push(*hotkey);
        }
    }
    if let Some(manager) = &hotkeys.manager
        && let Err(error) = manager.unregister_all(&old)
    {
        tracing::warn!("unregistering global hotkeys failed: {error}");
    }
    hotkeys.bindings.clear();
    hotkeys.unavailable.clear();
}

#[cfg(target_os = "linux")]
fn clean_capture_shortcut_conflicts(actions: &[HotkeyAction]) -> bool {
    actions
        .iter()
        .any(|action| *action != HotkeyAction::StopRecording)
}

#[cfg(target_os = "linux")]
struct WaylandStop {
    generation: u64,
    label: String,
    ready: bool,
    cancel: flume::Sender<()>,
    ended: flume::Sender<()>,
    worker: Option<tokio::task::JoinHandle<Result<(), String>>>,
    cleanup: Option<futures_util::future::Shared<gpui::Task<Result<(), String>>>>,
}

#[cfg(target_os = "linux")]
impl Global for WaylandStop {}

#[cfg(target_os = "linux")]
enum WaylandStopEvent {
    Ready(String),
    Key(HotKeyState),
    Activate,
    Unavailable(String),
    PortalApproved(usize),
    PortalReleased,
    Screenshot(String),
}

#[cfg(target_os = "linux")]
pub fn clean_capture_stop_message(cx: &App) -> String {
    if let Some(stop) = cx.try_global::<WaylandStop>() {
        return stop.label.clone();
    }
    tr::dialog::capture::shortcut_hint("Ctrl+Shift+F9")
}

#[cfg(target_os = "linux")]
fn clean_capture_shortcut_label(trigger: &str) -> String {
    tr::dialog::capture::shortcut_hint(readable_trigger(trigger))
}

/// Portal backends describe triggers in their own words: GNOME says
/// "Press <Shift><Control>F9", KDE "Ctrl+Shift+F9". Show one form.
#[cfg(any(target_os = "linux", test))]
fn readable_trigger(trigger: &str) -> String {
    let trigger = trigger.trim();
    let trigger = trigger
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("press "))
        .map_or(trigger, |_| trigger[6..].trim_start());
    let mut readable = String::new();
    let mut rest = trigger;
    while let Some(open) = rest.strip_prefix('<') {
        let Some(end) = open.find('>') else { break };
        let modifier = match open[..end].to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => "Ctrl",
            "shift" => "Shift",
            "alt" | "mod1" => "Alt",
            "super" | "meta" | "mod4" | "hyper" => "Super",
            _ => &open[..end],
        };
        readable.push_str(modifier);
        readable.push('+');
        rest = &open[end + 1..];
    }
    readable.push_str(rest);
    readable
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
enum ShortcutChange {
    Relabel(String),
    Unchanged,
    Removed,
}

/// `ShortcutsChanged` reports the session's registered shortcuts, and GNOME
/// sends one right after every bind it approves. Activation is matched by
/// shortcut id, so a new trigger only changes what the prompt should say. The
/// Stop control is lost only when the portal lists shortcuts without this one;
/// an empty list is ambiguous across backends and must not end a recording.
#[cfg(any(target_os = "linux", test))]
fn shortcut_change<'a>(
    shortcuts: impl IntoIterator<Item = (&'a str, &'a str)>,
    shortcut_id: &str,
) -> ShortcutChange {
    let mut listed = false;
    let ours = shortcuts.into_iter().find(|(id, _)| {
        listed = true;
        *id == shortcut_id
    });
    match ours {
        None if listed => ShortcutChange::Removed,
        None => ShortcutChange::Unchanged,
        Some((_, trigger)) if trigger.trim().is_empty() => ShortcutChange::Unchanged,
        Some((_, trigger)) => ShortcutChange::Relabel(trigger.to_owned()),
    }
}

/// GNOME and KDE remember an approved shortcut by its id, so every recording
/// asks for the same one and the approval dialog appears only the first time.
#[cfg(any(target_os = "linux", test))]
pub(crate) const RECORDING_STOP_SHORTCUT_ID: &str = "cap-recording-stop";

/// The combo the recording Stop shortcut asks the desktop for.
#[cfg(target_os = "linux")]
pub(crate) const RECORDING_STOP_TRIGGER: &str = "CTRL+SHIFT+F9";

/// GNOME stores exactly the shortcuts of the last bind, approved in its dialog
/// or granted without one (seen on GNOME 50: a screenshot-only bind after a
/// recording dropped Stop, and the next recording asked again). So the
/// screenshot session and a recording's session both bind this whole set.
#[cfg(target_os = "linux")]
pub(crate) fn portal_bind(
    screenshots: &[crate::wayland_shortcuts::Request],
) -> Vec<(&'static str, &'static str, Option<&str>)> {
    std::iter::once((
        RECORDING_STOP_SHORTCUT_ID,
        tr::dialog::capture::shortcut_description(),
        Some(RECORDING_STOP_TRIGGER),
    ))
    .chain(
        screenshots
            .iter()
            .filter(|shortcut| shortcut.id != RECORDING_STOP_SHORTCUT_ID)
            .map(|shortcut| {
                (
                    shortcut.id,
                    shortcut.description,
                    shortcut.trigger.as_deref(),
                )
            }),
    )
    .collect()
}

#[cfg(target_os = "linux")]
fn reserve_wayland_stop(generation: u64, cx: &mut App) -> anyhow::Result<()> {
    reserve_wayland_stop_for(generation, false, cx)
}

/// A Wayland Stop control is still reserved or being cleaned up.
#[cfg(target_os = "linux")]
pub fn wayland_stop_reserved(cx: &App) -> bool {
    cx.has_global::<WaylandStop>()
}

/// The Stop control of a Wayland recording that keeps its controls on
/// screen: the tray Stop icon wherever a hidden recording would land on it,
/// and no shortcut that would have to be approved. Start does not wait.
#[cfg(target_os = "linux")]
pub fn reserve_visible_wayland_stop(generation: u64, cx: &mut App) -> anyhow::Result<()> {
    reserve_wayland_stop_for(generation, true, cx)
}

#[cfg(target_os = "linux")]
fn reserve_wayland_stop_for(generation: u64, visible: bool, cx: &mut App) -> anyhow::Result<()> {
    anyhow::ensure!(
        !cx.has_global::<WaylandStop>(),
        "A recording Stop control is already reserved"
    );
    // A recording with its controls on screen binds no shortcut, so the
    // screenshot shortcuts keep their session.
    let hold = if visible {
        crate::wayland_shortcuts::RecordingHold::default()
    } else {
        crate::wayland_shortcuts::hold_for_recording(cx)
    };
    let (cancel, cancelled) = flume::bounded(1);
    let (ended, capture_ended) = flume::bounded(1);
    let (events, received) = flume::unbounded();
    let worker = gpui_tokio::Tokio::handle(cx).spawn(run_wayland_stop(
        generation,
        visible,
        hold,
        cancelled,
        capture_ended,
        events,
    ));
    cx.set_global(WaylandStop {
        generation,
        label: tr::dialog::capture::approve_shortcut().into(),
        ready: false,
        cancel,
        ended,
        worker: Some(worker),
        cleanup: None,
    });
    cx.spawn(async move |cx| {
        while let Ok(event) = received.recv_async().await {
            cx.update(|cx| {
                if cx
                    .try_global::<WaylandStop>()
                    .is_none_or(|stop| stop.generation != generation)
                {
                    return;
                }
                let event = match event {
                    WaylandStopEvent::PortalApproved(screenshots) => {
                        crate::wayland_shortcuts::recording_approved(screenshots, cx);
                        return;
                    }
                    WaylandStopEvent::PortalReleased => {
                        crate::wayland_shortcuts::release_from_recording(cx);
                        return;
                    }
                    WaylandStopEvent::Screenshot(id) => {
                        crate::wayland_shortcuts::activated_by_recording(&id, cx);
                        return;
                    }
                    event => event,
                };
                let stop = cx.global_mut::<WaylandStop>();
                match event {
                    WaylandStopEvent::Ready(label) => {
                        tracing::info!(%label, "recording Stop control ready");
                        stop.ready = true;
                        stop.label = label;
                        app_windows::notify_clean_capture_preflight(cx);
                    }
                    WaylandStopEvent::Key(state) if stop.ready => {
                        app_windows::handle_owned_clean_capture_shortcut(generation, state, cx);
                    }
                    WaylandStopEvent::Activate if stop.ready => {
                        app_windows::handle_owned_clean_capture_shortcut(
                            generation,
                            HotKeyState::Pressed,
                            cx,
                        );
                        app_windows::handle_owned_clean_capture_shortcut(
                            generation,
                            HotKeyState::Released,
                            cx,
                        );
                    }
                    WaylandStopEvent::Unavailable(error) => {
                        let was_ready = stop.ready;
                        stop.ready = false;
                        app_windows::clean_capture_stop_unavailable(
                            generation, error, was_ready, cx,
                        );
                    }
                    _ => {}
                }
            });
        }
        cx.update(|cx| {
            if let Some(was_ready) = cx
                .try_global::<WaylandStop>()
                .filter(|stop| stop.generation == generation && stop.cleanup.is_none())
                .map(|stop| stop.ready)
            {
                app_windows::clean_capture_stop_unavailable(
                    generation,
                    "The recording Stop worker ended".into(),
                    was_ready,
                    cx,
                );
            }
        });
    })
    .detach();
    Ok(())
}

#[cfg(target_os = "linux")]
async fn run_wayland_stop(
    generation: u64,
    visible: bool,
    hold: crate::wayland_shortcuts::RecordingHold,
    cancel: flume::Receiver<()>,
    capture_ended: flume::Receiver<()>,
    events: flume::Sender<WaylandStopEvent>,
) -> Result<(), String> {
    if visible {
        // Binding the shortcut may ask the person, and no question may come
        // up while a recording runs. GNOME and KDE ask; where their portal
        // opens a session a hidden recording would use the shortcut, so none
        // then. Everywhere else a hidden recording ends on the tray (Hyprland
        // binds without describing the shortcut), and so does this one.
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if asks_before_binding(&desktop) {
            match portal_session_opens().await {
                Ok(()) => {
                    tracing::info!(
                        "the Stop shortcut needs the person's approval; the controls stop this recording"
                    );
                    return Ok(());
                }
                Err(error) => {
                    tracing::info!(%error, "the shortcut portal is unavailable");
                }
            }
        }
        tracing::info!("Using the recording Stop tray while the controls are on screen");
        return match run_tray_stop(generation, &cancel, &capture_ended, &events).await {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = events.send(WaylandStopEvent::Unavailable(error.to_string()));
                if error.is::<StopTrayNeverRegistered>() {
                    Ok(())
                } else {
                    Err(error.to_string())
                }
            }
        };
    }
    let mut ready = false;
    let mut fallback_safe = true;
    // Two Cap sessions binding the same shortcuts must not overlap: without a
    // confirmed close of the screenshot session, use the tray instead.
    // Nothing is opened before that close, so a cancel while waiting has
    // nothing to clean up. A session still closing is handed back, so the
    // next screenshot session waits for it instead of overlapping it.
    let idle_closed = match hold.idle_session {
        Some(mut idle_session) => {
            let waited = tokio::select! {
                _ = cancel.recv_async() => None,
                closed = tokio::time::timeout(std::time::Duration::from_secs(8), &mut idle_session) => Some(closed),
            };
            match waited {
                None => {
                    crate::wayland_shortcuts::hand_back_closing_session(idle_session);
                    return Ok(());
                }
                Some(Ok(closed)) => matches!(closed, Ok(true)),
                Some(Err(_)) => {
                    crate::wayland_shortcuts::hand_back_closing_session(idle_session);
                    false
                }
            }
        }
        None => true,
    };
    let result = if idle_closed {
        run_portal_stop(
            &hold.screenshots,
            &cancel,
            &events,
            &mut ready,
            &mut fallback_safe,
        )
        .await
    } else {
        Err(anyhow::anyhow!(
            "The screenshot shortcut session has not closed"
        ))
    };
    if cancel.is_disconnected() || !cancel.is_empty() {
        if !idle_closed {
            return Ok(());
        }
        return result.map_err(|error| error.to_string());
    }
    if result.is_ok() {
        return Ok(());
    }
    if !fallback_safe {
        let error = format!(
            "The recording shortcut registration could not be cleaned up safely: {}",
            result.unwrap_err()
        );
        let _ = events.send(WaylandStopEvent::Unavailable(error.clone()));
        return Err(error);
    }
    if ready {
        if let Err(error) = result {
            let _ = events.send(WaylandStopEvent::Unavailable(error.to_string()));
        }
        return Ok(());
    }
    if let Err(error) = result {
        tracing::info!(%error, "Using the recording Stop tray instead of GlobalShortcuts");
    }
    let _ = events.send(WaylandStopEvent::PortalReleased);
    match run_tray_stop(generation, &cancel, &capture_ended, &events).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = events.send(WaylandStopEvent::Unavailable(error.to_string()));
            // A tray that never registered left nothing to clean up; failing
            // here would block every later recording behind a cleanup error.
            if error.is::<StopTrayNeverRegistered>() {
                Ok(())
            } else {
                Err(error.to_string())
            }
        }
    }
}

/// The recording Stop tray could not register at all (no StatusNotifier
/// watcher, as on GNOME without the AppIndicator extension).
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct StopTrayNeverRegistered(String);

#[cfg(target_os = "linux")]
impl std::fmt::Display for StopTrayNeverRegistered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(target_os = "linux")]
impl std::error::Error for StopTrayNeverRegistered {}

#[cfg(target_os = "linux")]
fn wayland_tray_icon(png: &[u8]) -> anyhow::Result<cap_utils::linux_recording_stop::StopTrayIcon> {
    let image = image::load_from_memory(png)?
        .resize_exact(32, 32, image::imageops::FilterType::Triangle)
        .into_rgba8();
    cap_utils::linux_recording_stop::StopTrayIcon::from_rgba(
        image.width(),
        image.height(),
        image.as_raw(),
    )
    .map_err(anyhow::Error::msg)
}

#[cfg(target_os = "linux")]
fn wayland_stop_icons() -> anyhow::Result<(
    cap_utils::linux_recording_stop::StopTrayIcon,
    cap_utils::linux_recording_stop::StopTrayIcon,
)> {
    Ok((
        wayland_tray_icon(include_bytes!("../assets/tray/tray-start-icon.png"))?,
        wayland_tray_icon(include_bytes!("../assets/tray/tray-stop-icon.png"))?,
    ))
}

#[cfg(target_os = "linux")]
fn wayland_stop_labels() -> cap_utils::linux_recording_stop::StopTrayLabels {
    cap_utils::linux_recording_stop::StopTrayLabels {
        start_title: tr::dialog::capture::tray_start_title().into(),
        stop_title: tr::dialog::capture::tray_stop_title().into(),
        start_entry: tr::dialog::capture::tray_start_entry().into(),
        stop_entry: tr::dialog::capture::tray_stop_entry().into(),
    }
}

#[cfg(target_os = "linux")]
async fn join_wayland_stop_worker(
    worker: Option<tokio::task::JoinHandle<Result<(), String>>>,
) -> Result<(), String> {
    let worker = worker.ok_or_else(|| "Recording Stop worker ownership was lost".to_string())?;
    worker
        .await
        .map_err(|error| format!("Recording Stop worker failed: {error}"))?
}

#[cfg(target_os = "linux")]
async fn run_tray_stop(
    generation: u64,
    cancel: &flume::Receiver<()>,
    capture_ended: &flume::Receiver<()>,
    events: &flume::Sender<WaylandStopEvent>,
) -> anyhow::Result<()> {
    use cap_utils::linux_recording_stop::{StopTray, StopTrayEvent};
    // Cap's own tray item leaves until this control's item is closed again.
    let _aside = crate::tray::StepAside::begin().await;
    let (start_icon, stop_icon) = wayland_stop_icons()
        .map_err(|error| anyhow::Error::new(StopTrayNeverRegistered(error.to_string())))?;
    let tray = StopTray::open(generation, start_icon, stop_icon, wayland_stop_labels())
        .await
        .map_err(|error| {
            if error.can_fallback() {
                anyhow::Error::new(StopTrayNeverRegistered(error.to_string()))
            } else {
                anyhow::anyhow!("Recording Stop tray registration cleanup is unconfirmed: {error}")
            }
        })?;
    let received = tray.events();
    let outcome = async {
        events.send(WaylandStopEvent::Ready(tr::dialog::capture::tray_stop_hint().into()))?;
        let mut ended = false;
        loop {
            tokio::select! {
                biased;
                _ = cancel.recv_async() => return Ok(()),
                signal = capture_ended.recv_async(), if !ended => {
                    ended = true;
                    if signal.is_ok() {
                        tray.show_ended().await;
                    }
                }
                event = received.recv_async() => match event? {
                    StopTrayEvent::Activated { generation: owner } if owner == generation => events.send(WaylandStopEvent::Activate)?,
                    StopTrayEvent::Unavailable { generation: owner } if owner == generation => anyhow::bail!("The recording Stop tray is no longer available"),
                    _ => {}
                }
            }
        }
    }.await;
    let closed = tray.close().await.map_err(anyhow::Error::msg);
    outcome.and(closed)
}

/// Whether the desktop asks the person before a GlobalShortcuts bind: GNOME
/// and KDE do, from `XDG_CURRENT_DESKTOP` (a `:`-separated list).
#[cfg(any(target_os = "linux", test))]
fn asks_before_binding(current_desktop: &str) -> bool {
    current_desktop
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("GNOME") || desktop.eq_ignore_ascii_case("KDE"))
}

/// Whether the GlobalShortcuts portal opens a session for Cap, closed again
/// at once. Nothing is bound, so nothing is asked or stored.
#[cfg(target_os = "linux")]
async fn portal_session_opens() -> anyhow::Result<()> {
    use ashpd::desktop::global_shortcuts::GlobalShortcuts;
    use std::time::Duration;
    let portal = tokio::time::timeout(Duration::from_secs(5), GlobalShortcuts::new()).await??;
    tokio::time::timeout(
        Duration::from_secs(5),
        portal.get_property::<u32>("version"),
    )
    .await??;
    let session = tokio::time::timeout(Duration::from_secs(5), portal.create_session()).await??;
    if let Err(error) = tokio::time::timeout(Duration::from_secs(3), session.close()).await {
        tracing::warn!(%error, "the probe shortcut session did not close in time");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn run_portal_stop(
    screenshots: &[crate::wayland_shortcuts::Request],
    cancel: &flume::Receiver<()>,
    events: &flume::Sender<WaylandStopEvent>,
    ready: &mut bool,
    fallback_safe: &mut bool,
) -> anyhow::Result<()> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;
    use std::time::Duration;
    let portal = tokio::time::timeout(Duration::from_secs(5), GlobalShortcuts::new()).await??;
    tokio::time::timeout(
        Duration::from_secs(5),
        portal.get_property::<u32>("version"),
    )
    .await??;
    let session = tokio::time::timeout(Duration::from_secs(5), portal.create_session()).await??;
    *fallback_safe = false;
    let outcome = async {
        let session_path = serde_json::to_value(&session)?.as_str().ok_or_else(|| anyhow::anyhow!("Invalid shortcut session identity"))?.to_owned();
        let shortcut_id = RECORDING_STOP_SHORTCUT_ID;
        let activated = portal.receive_activated().await?;
        let deactivated = portal.receive_deactivated().await?;
        let changed = portal.receive_shortcuts_changed().await?;
        let closed = session.receive_closed().await?;
        futures_util::pin_mut!(activated, deactivated, changed, closed);
        let shortcuts: Vec<NewShortcut> = portal_bind(screenshots).iter().map(|(id, description, trigger)| NewShortcut::new(*id, *description).preferred_trigger(*trigger)).collect();
        let bind = portal.bind_shortcuts(&session, &shortcuts, None);
        let response = tokio::select! {
            _ = cancel.recv_async() => return Ok(()),
            response = tokio::time::timeout(Duration::from_secs(60), bind) => response??.response()?,
        };
        let shortcut = response.shortcuts().iter().find(|shortcut| shortcut.id() == shortcut_id).ok_or_else(|| anyhow::anyhow!("The portal did not grant the recording Stop shortcut"))?;
        let label = shortcut.trigger_description();
        anyhow::ensure!(!label.trim().is_empty(), "The portal did not describe the granted Stop shortcut");
        let granted_screenshots = response.shortcuts().iter().filter(|granted| screenshots.iter().any(|shortcut| shortcut.id == granted.id())).count();
        events.send(WaylandStopEvent::PortalApproved(granted_screenshots))?;
        events.send(WaylandStopEvent::Ready(clean_capture_shortcut_label(label)))?;
        *ready = true;
        loop {
            tokio::select! {
                biased;
                _ = cancel.recv_async() => return Ok(()),
                event = activated.next() => {
                    let event = event.ok_or_else(|| anyhow::anyhow!("Recording shortcut activation stream closed"))?;
                    if event.session_handle().as_str() != session_path { continue; }
                    if event.shortcut_id() == shortcut_id { crate::wayland_clipboard::remember_stop_activation(event.options().get("activation_token").and_then(|token| token.downcast_ref::<&str>().ok())); events.send(WaylandStopEvent::Key(HotKeyState::Pressed))?; }
                    else if screenshots.iter().any(|shortcut| shortcut.id == event.shortcut_id()) { events.send(WaylandStopEvent::Screenshot(event.shortcut_id().to_owned()))?; }
                }
                event = deactivated.next() => {
                    let event = event.ok_or_else(|| anyhow::anyhow!("Recording shortcut release stream closed"))?;
                    if event.session_handle().as_str() == session_path && event.shortcut_id() == shortcut_id { crate::wayland_clipboard::remember_stop_release_activation(event.options().get("activation_token").and_then(|token| token.downcast_ref::<&str>().ok())); events.send(WaylandStopEvent::Key(HotKeyState::Released))?; }
                }
                event = changed.next() => {
                    let event = event.ok_or_else(|| anyhow::anyhow!("Recording shortcut change stream closed"))?;
                    if event.session_handle().as_str() != session_path { continue; }
                    let shortcuts = event.shortcuts().iter().map(|shortcut| (shortcut.id(), shortcut.trigger_description()));
                    match shortcut_change(shortcuts, shortcut_id) {
                        ShortcutChange::Relabel(label) => events.send(WaylandStopEvent::Ready(clean_capture_shortcut_label(&label)))?,
                        ShortcutChange::Unchanged => {}
                        ShortcutChange::Removed => anyhow::bail!("The recording shortcut was removed. Recording has stopped."),
                    }
                }
                _ = closed.next() => anyhow::bail!("The recording shortcut session closed"),
            }
        }
    }.await;
    // The recording this Stop control served has ended; a later link copy
    // must not raise Cap with its press's token.
    crate::wayland_clipboard::forget_stop_activation();
    let closed = tokio::time::timeout(Duration::from_secs(3), session.close()).await;
    match closed {
        Ok(Ok(())) => {
            *fallback_safe = true;
            outcome
        }
        Ok(Err(error)) => Err(error.into()),
        Err(error) => Err(error.into()),
    }
}

/// The engine's own text for a taken key is a debug dump; the person reads
/// this (translated where it is shown) and the log keeps the dump.
#[cfg(target_os = "linux")]
const STOP_KEY_TAKEN: &str = "Another app is using Ctrl+Shift+F9, so recording has not started. Close that app or change its shortcut, then try again.";

#[cfg(target_os = "linux")]
pub fn reserve_clean_capture_stop(
    generation: u64,
    wayland: bool,
    cx: &mut App,
) -> anyhow::Result<()> {
    if wayland {
        return reserve_wayland_stop(generation, cx);
    }
    if !cx.has_global::<Hotkeys>() {
        anyhow::bail!("Global shortcuts are unavailable. Recording has not started.");
    }
    let hotkeys = cx.global_mut::<Hotkeys>();
    if hotkeys.capture_stop.is_some() {
        anyhow::bail!("A recording shortcut is already reserved.");
    }
    let key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F9);
    let mut actions = actions_for(&hotkeys.bindings, key.id());
    actions.extend(unregistered_scoped_actions(
        &store::hotkeys_raw(),
        &hotkeys.bindings,
        key.id(),
    ));
    if clean_capture_shortcut_conflicts(&actions) {
        anyhow::bail!(tr::dialog::capture::shortcut_conflict());
    }
    if actions.is_empty() {
        let registered = hotkeys.manager().and_then(|manager| {
            manager.register(key).map_err(|error| {
                // X11 reports a key another client grabbed as already registered.
                if matches!(error, global_hotkey::Error::AlreadyRegistered(_)) {
                    tracing::warn!(%error, "another app holds the recording Stop shortcut");
                    STOP_KEY_TAKEN.to_string()
                } else {
                    error.to_string()
                }
            })
        });
        if let Err(error) = registered {
            hotkeys.release_idle_manager();
            if error == STOP_KEY_TAKEN {
                anyhow::bail!(STOP_KEY_TAKEN);
            }
            anyhow::bail!("Ctrl+Shift+F9 is unavailable: {error}. Recording has not started.");
        }
    }
    hotkeys.capture_stop = Some(key);
    Ok(())
}

#[cfg(target_os = "linux")]
pub type CleanStopCleanup = futures_util::future::BoxFuture<'static, Result<(), String>>;

#[cfg(target_os = "linux")]
pub fn begin_wayland_stop_cleanup(cx: &mut App) -> CleanStopCleanup {
    if cx.has_global::<WaylandStop>() {
        use futures_util::FutureExt;
        let executor = cx.background_executor().clone();
        let stop = cx.global_mut::<WaylandStop>();
        if stop.cleanup.is_none() {
            let worker = stop.worker.take();
            let _ = stop.cancel.send(());
            stop.cleanup = Some(executor.spawn(join_wayland_stop_worker(worker)).shared());
        }
        let cleanup = stop.cleanup.as_ref().unwrap().clone();
        return Box::pin(async move {
            tokio::time::timeout(std::time::Duration::from_secs(3), cleanup)
                .await
                .map_err(|_| {
                    "Recording Stop cleanup has not joined; its worker remains owned".to_string()
                })?
        });
    }
    Box::pin(async { Ok(()) })
}

/// The tray control stops showing a recording at once; its removal still waits
/// for Cap's windows to come back.
#[cfg(target_os = "linux")]
pub fn clean_capture_stop_ended(generation: u64, cx: &mut App) {
    if let Some(stop) = cx
        .try_global::<WaylandStop>()
        .filter(|stop| stop.generation == generation)
    {
        let _ = stop.ended.try_send(());
    }
}

#[cfg(target_os = "linux")]
pub fn release_clean_capture_stop(cx: &mut App) {
    if !cx.has_global::<Hotkeys>() {
        return;
    }
    let hotkeys = cx.global_mut::<Hotkeys>();
    let Some(key) = hotkeys.capture_stop.take() else {
        return;
    };
    if actions_for(&hotkeys.bindings, key.id()).is_empty()
        && let Some(manager) = &hotkeys.manager
        && let Err(error) = manager.unregister(key)
    {
        tracing::warn!(%error, "Could not release the temporary recording shortcut");
    }
    reload(cx);
}

#[cfg(target_os = "linux")]
pub fn complete_clean_capture_stop(generation: u64, cx: &mut App) {
    if cx
        .try_global::<WaylandStop>()
        .is_some_and(|stop| stop.generation == generation && stop.cleanup.is_some())
    {
        let _closed = cx.remove_global::<WaylandStop>();
        crate::wayland_shortcuts::release_from_recording(cx);
    }
}

fn stored_binding(key: &str, value: &serde_json::Value) -> Option<(HotkeyAction, HotKey)> {
    let Some(action) = HotkeyAction::from_store_key(key) else {
        tracing::debug!(key, "hotkey action unknown to this build; skipped");
        return None;
    };
    let Some(binding) = store::hotkey_from_value(value) else {
        tracing::warn!(key, "unparseable hotkey binding in the store");
        return None;
    };
    let Ok(code) = Code::from_str(&binding.code) else {
        tracing::warn!(key, code = %binding.code, "unknown hotkey code");
        return None;
    };
    let mut mods = Modifiers::empty();
    if binding.meta {
        mods |= Modifiers::META;
    }
    if binding.ctrl {
        mods |= Modifiers::CONTROL;
    }
    if binding.alt {
        mods |= Modifiers::ALT;
    }
    if binding.shift {
        mods |= Modifiers::SHIFT;
    }
    Some((action, HotKey::new(Some(mods), code)))
}

fn register_binding(hotkeys: &mut Hotkeys, action: HotkeyAction, hotkey: HotKey) {
    // The same combo bound to a second action keeps the one OS
    // registration; the dispatch fires every action on it, the way the
    // Tauri handler loops the whole map per press (`hotkeys.rs:201-205`
    // over there).
    if hotkeys
        .bindings
        .iter()
        .any(|(existing, _)| existing.id() == hotkey.id())
    {
        hotkeys.bindings.push((hotkey, action));
        return;
    }
    let registered = hotkeys
        .manager()
        .and_then(|manager| manager.register(hotkey).map_err(|error| error.to_string()));
    match registered {
        Ok(()) => {
            hotkeys
                .unavailable
                .retain(|unavailable| *unavailable != action);
            hotkeys.bindings.push((hotkey, action));
        }
        Err(error) => {
            tracing::warn!(?action, "registering global hotkey failed: {error}");
            if !hotkeys.unavailable.contains(&action) {
                hotkeys.unavailable.push(action);
            }
        }
    }
}

/// Recording-scoped actions bound to `id` in the store but not registered
/// yet. The temporary Stop shortcut is reserved before a recording starts,
/// when the marker shortcut is still unregistered, so its conflict check has
/// to read the store.
#[cfg(any(target_os = "linux", test))]
fn unregistered_scoped_actions(
    stored: &serde_json::Map<String, serde_json::Value>,
    bindings: &[(HotKey, HotkeyAction)],
    id: u32,
) -> Vec<HotkeyAction> {
    stored
        .iter()
        .filter_map(|(key, value)| stored_binding(key, value))
        .filter(|(action, hotkey)| {
            action.recording_scoped()
                && hotkey.id() == id
                && !bindings.iter().any(|(_, bound)| bound == action)
        })
        .map(|(action, _)| action)
        .collect()
}

fn registers_now(action: HotkeyAction, scopes: RecordingScopes) -> bool {
    match action {
        HotkeyAction::AddRecordingMarker => scopes.markers,
        HotkeyAction::ToggleDrawing => scopes.drawing,
        // Unregistered where no engine exists, so the combos stay with other apps.
        HotkeyAction::Shot(crate::screenshot_entry::ShotAction::Text)
        | HotkeyAction::CaptureTextWithLineBreaks
        | HotkeyAction::CaptureTextWithoutLineBreaks => crate::text_capture::SUPPORTED,
        _ => true,
    }
}

fn register_from_store(cx: &mut App) {
    let stored = store::hotkeys_raw();
    let hotkeys = cx.global_mut::<Hotkeys>();
    let scope = hotkeys.recording_scopes;
    for (key, value) in &stored {
        let Some((action, hotkey)) = stored_binding(key, value) else {
            continue;
        };
        if !registers_now(action, scope) {
            continue;
        }
        register_binding(hotkeys, action, hotkey);
    }
    hotkeys.release_idle_manager();
    tracing::info!(count = hotkeys.bindings.len(), "global hotkeys registered");
    crate::tray::refresh_menu(cx);
    #[cfg(target_os = "linux")]
    crate::wayland_shortcuts::sync(cx);
}

fn register_scoped_from_store(cx: &mut App) {
    let stored = store::hotkeys_raw();
    let hotkeys = cx.global_mut::<Hotkeys>();
    let scopes = hotkeys.recording_scopes;
    for (key, value) in &stored {
        let Some((action, hotkey)) = stored_binding(key, value) else {
            continue;
        };
        if action.recording_scoped()
            && registers_now(action, scopes)
            && !hotkeys.bindings.iter().any(|(_, bound)| *bound == action)
        {
            register_binding(hotkeys, action, hotkey);
        }
    }
    hotkeys.release_idle_manager();
}

fn unregister_scoped(cx: &mut App) {
    let hotkeys = cx.global_mut::<Hotkeys>();
    let scopes = hotkeys.recording_scopes;
    let (scoped, kept): (Vec<_>, Vec<_>) = hotkeys
        .bindings
        .drain(..)
        .partition(|(_, action)| action.recording_scoped() && !registers_now(*action, scopes));
    hotkeys.bindings = kept;
    for (hotkey, _) in scoped {
        #[cfg(target_os = "linux")]
        if hotkeys
            .capture_stop
            .is_some_and(|stop| stop.id() == hotkey.id())
        {
            continue;
        }
        if hotkeys
            .bindings
            .iter()
            .any(|(existing, _)| existing.id() == hotkey.id())
        {
            continue;
        }
        if let Some(manager) = &hotkeys.manager
            && let Err(error) = manager.unregister(hotkey)
        {
            tracing::warn!("unregistering a recording hotkey failed: {error}");
        }
    }
    hotkeys.release_idle_manager();
}

/// `CAP_GPUI_AUTO_HOTKEY=<store key>`: run an action's dispatch arm without
/// the OS keypress (unprivileged synthetic key events are dropped, the same
/// reason every other `CAP_GPUI_AUTO_*` hook exists).
pub fn dispatch_for_harness(key: &str, cx: &mut App) {
    match HotkeyAction::from_store_key(key) {
        Some(action) => {
            let main = cx.global::<app_windows::AppWindows>().main;
            let selected = main.read(cx).map(|view| view.mode()).ok();
            tracing::info!(key, ?selected, "CAP_GPUI_AUTO_HOTKEY");
            dispatch(action, std::time::Instant::now(), cx);
        }
        None => tracing::error!(key, "CAP_GPUI_AUTO_HOTKEY: unknown action"),
    }
}

/// A shortcut the desktop pressed for Cap (the Wayland GlobalShortcuts
/// portal), dispatched as if its own grab had fired.
#[cfg(target_os = "linux")]
pub(crate) fn dispatch_now(action: HotkeyAction, cx: &mut App) {
    dispatch(action, std::time::Instant::now(), cx);
}

// The Tauri handler carries a ⌘, special case (`shortcut.mods ==
// Modifiers::META && shortcut.key == Code::Comma` opens Settings,
// `hotkeys.rs:191-196` over there) that is dead code at this pin:
// `HotKey::new` rewrites META into SUPER on every registration path, so no
// shortcut the handler ever sees carries META. Not reproduced -- the audit
// keeps the *observed* behaviour, which is that a Comma binding runs its
// action and nothing else.
fn dispatch_id(id: u32, pressed_at: std::time::Instant, cx: &mut App) {
    let actions = actions_for(&cx.global::<Hotkeys>().bindings, id);
    for action in actions {
        dispatch(action, pressed_at, cx);
    }
}

/// Every action bound to the pressed combo, in store order. The Tauri handler
/// loops the whole map per press (`hotkeys.rs:201-205` over there), so two
/// actions sharing one binding both fire.
fn actions_for(bindings: &[(HotKey, HotkeyAction)], id: u32) -> Vec<HotkeyAction> {
    bindings
        .iter()
        .filter(|(hotkey, _)| hotkey.id() == id)
        .map(|(_, action)| *action)
        .collect()
}

/// `handle_hotkey` (`hotkeys.rs:228-337` over there), against this app's
/// counterparts. Session methods are no-ops in the wrong phase, matching the
/// Tauri commands' own early returns.
fn dispatch(action: HotkeyAction, pressed_at: std::time::Instant, cx: &mut App) {
    tracing::info!(?action, "global hotkey");
    // Another capture asked for during a self-timer countdown: the countdown
    // stops with nothing taken, and the new capture starts as it would once
    // the countdown's overlays and dim are off screen.
    if starts_a_capture(action)
        && let Some(leaving) = crate::capture_overlay::cancel_countdown(cx)
    {
        tracing::info!(?action, "self-timer countdown cancelled for a new capture");
        cx.spawn(async move |cx| {
            app_windows::overlays_gone(leaving, cx.background_executor().clone()).await;
            cx.update(|cx| dispatch_capture(action, pressed_at, cx));
        })
        .detach();
        return;
    }
    dispatch_capture(action, pressed_at, cx);
}

fn dispatch_capture(action: HotkeyAction, pressed_at: std::time::Instant, cx: &mut App) {
    match mode_plan(action, selected_mode(action, cx)) {
        ModePlan::Start(mode) => start_from_hotkey(mode, cx),
        ModePlan::Picker(kind, mode) => app_windows::arm_picker(kind, mode, cx),
        ModePlan::Select(mode) => app_windows::set_recording_mode(mode, cx),
        ModePlan::Capture | ModePlan::Unrelated => dispatch_without_mode(action, pressed_at, cx),
    }
}

/// Whether `action` starts a screenshot capture (a picker, a session or a
/// shot), as opposed to opening a window or acting on earlier captures.
fn starts_a_capture(action: HotkeyAction) -> bool {
    use crate::screenshot_entry::ShotAction;
    match action {
        HotkeyAction::ScreenshotDisplay
        | HotkeyAction::ScreenshotWindow
        | HotkeyAction::ScreenshotArea
        | HotkeyAction::CaptureTextWithLineBreaks
        | HotkeyAction::CaptureTextWithoutLineBreaks => true,
        HotkeyAction::Shot(shot) => matches!(
            shot,
            ShotAction::AllInOne
                | ShotAction::Area
                | ShotAction::PreviousArea
                | ShotAction::Fullscreen
                | ShotAction::Window
                | ShotAction::Scrolling
                | ShotAction::SelfTimer
                | ShotAction::Text
                | ShotAction::AreaCopy
                | ShotAction::AreaSave
                | ShotAction::AreaAnnotate
                | ShotAction::AreaPin
        ),
        _ => false,
    }
}

/// The mode a shortcut reads: the one the user selected. The cycle shortcut
/// steps from the mode on screen instead, since a picker a shortcut opened
/// shows that shortcut's mode, not the selected one. An editor's armed
/// "Record new" flow only records in Studio, so the selected-mode start
/// does too.
fn selected_mode(action: HotkeyAction, cx: &mut App) -> Mode {
    let editor_flow = RecordingSession::global(cx)
        .read(cx)
        .editor_recording_target()
        .is_some();
    let main = cx.global::<app_windows::AppWindows>().main;
    main.update(cx, |view, _window, cx| match action {
        HotkeyAction::CycleRecordingMode => view.effective_mode(cx),
        HotkeyAction::StartRecording if editor_flow => Mode::Studio,
        _ => view.mode(),
    })
    .unwrap_or_else(|_| Mode::from_store())
}

fn dispatch_without_mode(action: HotkeyAction, pressed_at: std::time::Instant, cx: &mut App) {
    match action {
        HotkeyAction::AddRecordingMarker => {
            RecordingSession::global(cx)
                .update(cx, |session, cx| session.add_marker(pressed_at, cx));
        }
        HotkeyAction::ToggleDrawing => crate::live_draw::toggle(cx),
        HotkeyAction::StopRecording => {
            let session = RecordingSession::global(cx);
            if session.read(cx).phase == Phase::Idle && app_windows::preparing_recording(cx) {
                crate::deeplink::stop_recording(cx);
            } else {
                session.update(cx, |session, cx| session.stop(cx));
            }
        }
        HotkeyAction::RestartRecording => {
            RecordingSession::global(cx).update(cx, |session, cx| session.restart(cx));
        }
        HotkeyAction::TogglePauseRecording => {
            RecordingSession::global(cx).update(cx, |session, cx| session.toggle_pause(cx));
        }
        HotkeyAction::OpenRecordingPicker => {
            app_windows::show_main_window(cx);
            cx.activate(true);
        }
        HotkeyAction::ScreenshotDisplay => {
            let display = scap_targets::Display::get_containing_cursor()
                .unwrap_or_else(scap_targets::Display::primary);
            crate::screenshot::take_screenshot(
                ScreenCaptureTarget::Display { id: display.id() },
                cx,
            );
        }
        HotkeyAction::StartRecording
        | HotkeyAction::StartStudioRecording
        | HotkeyAction::StartInstantRecording
        | HotkeyAction::CycleRecordingMode
        | HotkeyAction::OpenRecordingPickerDisplay
        | HotkeyAction::OpenRecordingPickerWindow
        | HotkeyAction::OpenRecordingPickerArea
        | HotkeyAction::ScreenshotWindow
        | HotkeyAction::ScreenshotArea => {
            tracing::error!(?action, "mode shortcut reached the modeless dispatch");
        }
        HotkeyAction::ToggleMeetingNotes => crate::meetings_ui::live::toggle(cx),
        // Asked for from another app: the notes come forward, not only
        // their window (macOS keeps the app that was in front otherwise).
        HotkeyAction::OpenMeetingNotes => {
            crate::meetings_ui::live::open_document(None, cx);
            cx.activate(true);
        }
        HotkeyAction::NewNote => {
            crate::meetings_ui::documents::new_note(cx);
            cx.activate(true);
        }
        HotkeyAction::Shot(action) => crate::screenshot_entry::run(action, cx),
        HotkeyAction::CaptureTextWithLineBreaks => {
            crate::text_capture::start(crate::text_capture::LineBreaks::Keep, cx)
        }
        HotkeyAction::CaptureTextWithoutLineBreaks => {
            crate::text_capture::start(crate::text_capture::LineBreaks::Remove, cx)
        }
        HotkeyAction::PinLastScreenshot => crate::pinned_screenshots::pin_last_screenshot(cx),
        HotkeyAction::TogglePinsVisibility => crate::pinned_screenshots::toggle_visibility(cx),
        HotkeyAction::CloseAllPins => crate::pinned_screenshots::close_all(cx),
    }
}

fn microphone_available(name: &str) -> bool {
    use cap_recording::feeds::microphone::MicrophoneFeed;

    if cfg!(target_os = "macos") {
        MicrophoneFeed::list_names()
            .iter()
            .any(|device| device == name)
    } else if cfg!(target_os = "linux") {
        // Listing opens every ALSA device as the recording starts, which takes
        // a bare-card default from the sound server; it also misses a card
        // the open microphone already holds.
        MicrophoneFeed::is_connected(name)
    } else {
        MicrophoneFeed::list().contains_key(name)
    }
}

/// Starts a recording in the given mode (or falls back to the stored Studio/Instant mode)
/// for external deep-link triggers like Raycast, holding a permit so Stop cancels pending starts.
pub(crate) fn start_default_recording(mode: Option<Mode>, cx: &mut App) -> Result<(), String> {
    let resolved_mode = match mode.unwrap_or_else(Mode::from_store) {
        Mode::Studio => Mode::Studio,
        Mode::Instant | Mode::Screenshot => Mode::Instant,
    };
    let main = cx.global::<app_windows::AppWindows>().main;
    let can_set_mode = RecordingSession::global(cx).read(cx).phase == Phase::Idle
        && !app_windows::clean_capture_owned(cx)
        && main
            .read(cx)
            .is_ok_and(|view| !view.is_preparing_recording());
    if can_set_mode {
        app_windows::set_recording_mode(resolved_mode, cx);
    }
    let permit = main
        .update(cx, |view, _, cx| view.prepare_default_recording_start(cx))
        .map_err(|_| "The recording window is unavailable".to_string())??;
    let armed = main.read(cx).ok().and_then(|view| view.armed_target());
    let stored = stored_target();
    let confirm = store::GeneralSettings::load().confirm_without_microphone;
    let mic_name = main.read(cx).ok().and_then(|view| {
        view.microphone_selection()
            .map(|microphone| microphone.name.clone())
    });

    cx.spawn(async move |cx| {
        let target = cx
            .background_executor()
            .spawn(async move {
                pick_hotkey_target(armed, stored, target_is_live, || {
                    scap_targets::Display::get_containing_cursor()
                        .unwrap_or_else(scap_targets::Display::primary)
                        .id()
                })
            })
            .await;
        if !cx.update(|cx| default_start_is_current(main, &permit, cx)) {
            return;
        }
        if !confirm {
            cx.update(|cx| start_default_now(main, target, false, permit, cx));
            return;
        }
        let available = match mic_name {
            Some(name) => {
                cx.background_executor()
                    .spawn(async move { microphone_available(&name) })
                    .await
            }
            None => false,
        };
        if !cx.update(|cx| default_start_is_current(main, &permit, cx)) {
            return;
        }
        if available {
            cx.update(|cx| start_default_now(main, target, false, permit, cx));
            return;
        }
        let receiver = cx.update(|cx| {
            if !default_start_is_current(main, &permit, cx) {
                return None;
            }
            app_windows::show_main_window(cx);
            cx.activate(true);
            main.update(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    tr::main::mic_warning::title(),
                    Some(tr::dialog::no_microphone_body()),
                    &[
                        PromptButton::ok(tr::main::mic_warning::record_without()),
                        PromptButton::cancel(tr::common::cancel()),
                    ],
                    cx,
                )
            })
            .ok()
        });
        let Some(receiver) = receiver else {
            cx.update(|cx| finish_default_start(main, &permit, cx));
            return;
        };
        if receiver.await == Ok(0) {
            cx.update(|cx| start_default_now(main, target, true, permit, cx));
        } else {
            cx.update(|cx| finish_default_start(main, &permit, cx));
        }
    })
    .detach();
    Ok(())
}

/// `start_recording_from_hotkey` + the `RequestStartRecording` listener
/// (`hotkeys.rs:158-177`, `lib.rs:5529-5551` over there): confirm a start
/// without a working microphone, then record. Mic/camera come off the main
/// window's current selections through its ordinary start path.
///
/// The mode goes to this one start and the selected mode stays as it is, the
/// way the Tauri listener hands it straight to the engine. Setting it here
/// once left a Start Studio press switching the main window to Studio for
/// good (#3597). In Screenshot mode the same target is captured instead.
fn start_from_hotkey(mode: Mode, cx: &mut App) {
    let main = cx.global::<app_windows::AppWindows>().main;
    let screenshot = mode == Mode::Screenshot;
    let armed = main
        .read(cx)
        .ok()
        .and_then(|view| view.armed_target())
        .filter(|target| {
            !(screenshot
                && matches!(
                    target,
                    ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
                ))
        });
    let stored = stored_target();

    // `is_recording_active_or_pending` (`hotkeys.rs:162-170` over there): an
    // active session skips the confirm -- the re-start is a no-op either way,
    // `start_recording_with_target`'s phase check here and `start_recording`'s
    // over there.
    let idle = RecordingSession::global(cx).read(cx).phase == Phase::Idle;
    let confirm = !screenshot && idle && store::GeneralSettings::load().confirm_without_microphone;
    let mic_name = main.read(cx).ok().and_then(|view| {
        view.microphone_selection()
            .map(|microphone| microphone.name.clone())
    });

    cx.spawn(async move |cx| {
        // Window and display lookups enumerate the system, so they run off
        // the main thread along with the microphone probe below.
        let target = cx
            .background_executor()
            .spawn(async move {
                pick_hotkey_target(armed, stored, target_is_live, || {
                    scap_targets::Display::get_containing_cursor()
                        .unwrap_or_else(scap_targets::Display::primary)
                        .id()
                })
            })
            .await;
        if !confirm {
            cx.update(|cx| start_now(main, mode, target, cx));
            return;
        }
        // The availability probe the Tauri confirm runs. On macOS that is a
        // name match (`microphone_available_for_confirmation` over there):
        // `MicrophoneFeed::list()` reads every input device's configuration,
        // which held the hotkey start for over 100 ms. No selection means no
        // microphone, which needs no enumeration to know.
        let unselected = mic_name.is_none();
        let available = match mic_name {
            Some(name) => {
                cx.background_executor()
                    .spawn(async move { microphone_available(&name) })
                    .await
            }
            None => store::recording_microphone_off(),
        };
        if available {
            cx.update(|cx| start_now(main, mode, target, cx));
            return;
        }
        // The Tauri dialog, word for word
        // (`confirm_direct_recording_without_microphone`). gpui prompts are
        // window sheets rather than free-standing alerts, so the main window
        // comes forward to host it.
        let receiver = cx.update(|cx| {
            app_windows::show_main_window(cx);
            cx.activate(true);
            main.update(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    tr::main::mic_warning::title(),
                    Some(tr::dialog::no_microphone_body()),
                    &[
                        PromptButton::ok(tr::main::mic_warning::record_without()),
                        PromptButton::cancel(tr::common::cancel()),
                    ],
                    cx,
                )
            })
        });
        let Ok(receiver) = receiver else {
            return;
        };
        // `receiver.await.unwrap_or(false)`: a dismissed sheet records
        // nothing.
        if receiver.await == Ok(0) {
            if unselected {
                crate::main_window::remember_microphone_off(true);
            }
            cx.update(|cx| start_now(main, mode, target, cx));
        }
    })
    .detach();
}

/// What a Start shortcut records: the target selected in the main window,
/// else the last recorded target, else the display under the pointer -- and
/// only a candidate that still exists. The stored target can be whatever was
/// recorded last, possibly by the Tauri app long ago, and a closed window or
/// unplugged display used to fail the start with "target_display_crop:
/// Display not found". A stored camera-only target is skipped: without a
/// camera selected it cannot start, so only an explicit choice records it.
/// A stored audio-only target is skipped too: a shortcut that records the
/// screen should not quietly record sound alone because the last one did.
fn pick_hotkey_target(
    armed: Option<ScreenCaptureTarget>,
    stored: Option<ScreenCaptureTarget>,
    is_live: impl Fn(&ScreenCaptureTarget) -> bool,
    fallback_display: impl FnOnce() -> scap_targets::DisplayId,
) -> ScreenCaptureTarget {
    let stored = stored.filter(|target| {
        !matches!(
            target,
            ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
        )
    });
    [armed, stored]
        .into_iter()
        .flatten()
        .find(|target| is_live(target))
        .unwrap_or_else(|| ScreenCaptureTarget::Display {
            id: fallback_display(),
        })
}

fn target_is_live(target: &ScreenCaptureTarget) -> bool {
    match target {
        ScreenCaptureTarget::Display { id } => scap_targets::Display::from_id(id).is_some(),
        ScreenCaptureTarget::Window { id } => {
            scap_targets::Window::from_id(id).is_some_and(|window| window.display().is_some())
        }
        ScreenCaptureTarget::Area { screen, .. } => {
            scap_targets::Display::from_id(screen).is_some()
        }
        ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly => true,
    }
}

fn default_start_is_current(
    main: gpui::WindowHandle<crate::main_window::MainWindow>,
    permit: &RecordingStartPermit,
    cx: &mut App,
) -> bool {
    let current = main
        .update(cx, |view, _, cx| view.recording_start_is_current(permit, cx))
        .unwrap_or(false);
    if !current {
        finish_default_start(main, permit, cx);
    }
    current
}

fn start_now(
    main: gpui::WindowHandle<crate::main_window::MainWindow>,
    mode: Mode,
    target: ScreenCaptureTarget,
    cx: &mut App,
) {
    if mode == Mode::Screenshot {
        crate::screenshot::take_screenshot(target, cx);
        return;
    }
    main.update(cx, |view, window, cx| {
        view.start_recording_in_mode(target, mode, window, cx)
    })
    .ok();
}

fn finish_default_start(
    main: gpui::WindowHandle<crate::main_window::MainWindow>,
    permit: &RecordingStartPermit,
    cx: &mut App,
) {
    if main
        .update(cx, |view, _, _| view.finish_deep_link_start(permit))
        .is_err()
    {
        permit.cancel();
    }
}

fn start_default_now(
    main: gpui::WindowHandle<crate::main_window::MainWindow>,
    target: ScreenCaptureTarget,
    confirmed_without_microphone: bool,
    permit: RecordingStartPermit,
    cx: &mut App,
) {
    if main
        .update(cx, |view, _, cx| {
            view.start_recording_with_target_and_permit(
                target,
                Vec::new(),
                confirmed_without_microphone,
                permit.clone(),
                cx,
            )
        })
        .is_err()
    {
        permit.cancel();
    }
}

/// `RecordingSettingsStore.target`, straight off the shared store's JSON. A
/// missing key, a `null`, or a shape this build's `ScreenCaptureTarget` does
/// not know is `None` -- the primary-display fallback.
fn stored_target() -> Option<ScreenCaptureTarget> {
    let value = store::store_section(store::RECORDING_SETTINGS).remove("target")?;
    serde_json::from_value(value).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_gnome_and_kde_ask_before_a_shortcut_bind() {
        for desktop in ["GNOME", "ubuntu:GNOME", "KDE", "kde"] {
            assert!(super::asks_before_binding(desktop), "{desktop}");
        }
        for desktop in ["Hyprland", "sway", "niri", "wlroots", ""] {
            assert!(!super::asks_before_binding(desktop), "{desktop}");
        }
    }

    #[test]
    fn only_capture_shortcuts_cut_a_self_timer_countdown_short() {
        use super::{HotkeyAction, starts_a_capture};
        use crate::screenshot_entry::ShotAction;
        for action in [
            HotkeyAction::ScreenshotArea,
            HotkeyAction::ScreenshotWindow,
            HotkeyAction::ScreenshotDisplay,
            HotkeyAction::CaptureTextWithLineBreaks,
            HotkeyAction::Shot(ShotAction::Scrolling),
            HotkeyAction::Shot(ShotAction::AllInOne),
            HotkeyAction::Shot(ShotAction::PreviousArea),
            HotkeyAction::Shot(ShotAction::SelfTimer),
        ] {
            assert!(starts_a_capture(action), "{action:?}");
        }
        for action in [
            HotkeyAction::StartRecording,
            HotkeyAction::StopRecording,
            HotkeyAction::ToggleMeetingNotes,
            HotkeyAction::PinLastScreenshot,
            HotkeyAction::CloseAllPins,
            HotkeyAction::Shot(ShotAction::CaptureHistory),
            HotkeyAction::Shot(ShotAction::ToggleDesktopIcons),
            HotkeyAction::Shot(ShotAction::OpenFile),
        ] {
            assert!(!starts_a_capture(action), "{action:?}");
        }
    }

    #[test]
    fn the_manager_is_only_kept_while_a_shortcut_is_registered() {
        use super::{Code, HotKey, HotkeyAction, Hotkeys, Modifiers};

        let mut hotkeys = Hotkeys {
            manager: None,
            bindings: Vec::new(),
            unavailable: Vec::new(),
            paused: false,
            recording_scopes: super::RecordingScopes::default(),
            held: Vec::new(),
            #[cfg(target_os = "linux")]
            capture_stop: None,
        };
        assert!(hotkeys.idle());
        hotkeys.release_idle_manager();
        assert!(hotkeys.manager.is_none());

        let key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyR);
        hotkeys.bindings.push((key, HotkeyAction::StopRecording));
        assert!(!hotkeys.idle());
        hotkeys.bindings.clear();

        #[cfg(target_os = "linux")]
        {
            hotkeys.capture_stop = Some(key);
            assert!(!hotkeys.idle());
            hotkeys.capture_stop = None;
        }
        assert!(hotkeys.idle());
    }

    /// The marker shortcut only takes its combo while a Studio recording
    /// runs and the drawing one while a drawable recording runs; every other
    /// shortcut stays registered the whole time.
    #[test]
    fn only_the_marker_and_drawing_shortcuts_wait_for_a_recording() {
        use super::{ACTION_KEYS, HotkeyAction, RecordingScopes, registers_now};

        let both = RecordingScopes {
            markers: true,
            drawing: true,
        };
        let markers = RecordingScopes {
            markers: true,
            drawing: false,
        };
        let drawing = RecordingScopes {
            markers: false,
            drawing: true,
        };
        for (_, action) in ACTION_KEYS {
            let available = crate::text_capture::SUPPORTED
                || !matches!(
                    action,
                    HotkeyAction::CaptureTextWithLineBreaks
                        | HotkeyAction::CaptureTextWithoutLineBreaks
                );
            assert_eq!(registers_now(action, both), available, "{action:?}");
            assert_eq!(
                registers_now(action, RecordingScopes::default()),
                available
                    && !matches!(
                        action,
                        HotkeyAction::AddRecordingMarker | HotkeyAction::ToggleDrawing
                    ),
                "{action:?}"
            );
            assert_eq!(
                registers_now(action, markers),
                available && action != HotkeyAction::ToggleDrawing,
                "{action:?}"
            );
            assert_eq!(
                registers_now(action, drawing),
                available && action != HotkeyAction::AddRecordingMarker,
                "{action:?}"
            );
        }
    }

    /// Linux reserves Ctrl+Shift+F9 as a temporary Stop before a recording
    /// starts, while the marker shortcut is not registered yet, so a marker
    /// bound to that combo has to count as a conflict from the store.
    #[test]
    fn a_marker_on_the_temporary_stop_combo_is_a_conflict_before_it_registers() {
        use super::{Code, HotKey, HotkeyAction, Modifiers, unregistered_scoped_actions};

        let stop = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F9);
        let binding = |code: &str| serde_json::json!({ "code": code, "meta": false, "ctrl": true, "alt": false, "shift": true });
        let mut stored = serde_json::Map::new();
        stored.insert("addRecordingMarker".into(), binding("F9"));
        stored.insert("stopRecording".into(), binding("F9"));
        assert_eq!(
            unregistered_scoped_actions(&stored, &[], stop.id()),
            vec![HotkeyAction::AddRecordingMarker]
        );
        assert!(
            unregistered_scoped_actions(
                &stored,
                &[(stop, HotkeyAction::AddRecordingMarker)],
                stop.id()
            )
            .is_empty()
        );
        stored.insert("addRecordingMarker".into(), binding("F8"));
        assert!(unregistered_scoped_actions(&stored, &[], stop.id()).is_empty());
        #[cfg(target_os = "linux")]
        assert!(super::clean_capture_shortcut_conflicts(&[
            HotkeyAction::AddRecordingMarker
        ]));
    }

    #[test]
    fn the_default_marker_binding_parses_into_a_registration() {
        use super::{Code, HotKey, HotkeyAction, Modifiers, stored_binding};

        let value = serde_json::to_value(crate::store::default_recording_marker_hotkey()).unwrap();
        let (action, hotkey) = stored_binding("addRecordingMarker", &value).unwrap();
        assert_eq!(action, HotkeyAction::AddRecordingMarker);
        let expected = if cfg!(target_os = "macos") {
            HotKey::new(Some(Modifiers::META | Modifiers::CONTROL), Code::KeyM)
        } else {
            HotKey::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyM)
        };
        assert_eq!(hotkey.id(), expected.id());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn actual_stop_asset_is_resized_for_shared_tray_contract() {
        assert!(super::wayland_stop_icons().is_ok());
    }

    /// A recording start cancelled while the screenshot session is still
    /// closing opened nothing, so its Stop worker must end cleanly; an error
    /// here is kept by the cleanup and blocks every later recording.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_start_cancelled_during_the_handoff_ends_cleanly() {
        let idle_session = tokio::spawn(std::future::pending::<bool>());
        let (cancel, cancelled) = flume::bounded(1);
        let (_ended, capture_ended) = flume::bounded(1);
        let (events, _received) = flume::unbounded();
        cancel.send(()).unwrap();
        let hold = crate::wayland_shortcuts::RecordingHold {
            screenshots: Vec::new(),
            idle_session: Some(idle_session),
        };
        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            super::run_wayland_stop(1, false, hold, cancelled, capture_ended, events),
        )
        .await;
        assert_eq!(ended, Ok(Ok(())));
        // The still-closing session is handed back for the next screenshot
        // session to wait on.
        let closing = crate::wayland_shortcuts::take_closing_session();
        assert!(closing.is_some_and(|session| !session.is_finished()));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn wayland_stop_join_preserves_close_failure() {
        let worker = tokio::spawn(async { Err("native close failed".to_string()) });
        assert_eq!(
            super::join_wayland_stop_worker(Some(worker)).await,
            Err("native close failed".to_string())
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn wayland_stop_join_waits_for_the_owned_worker() {
        let (send, receive) = flume::bounded::<()>(1);
        let worker = tokio::spawn(async move {
            receive
                .recv_async()
                .await
                .map_err(|error| error.to_string())?;
            Ok(())
        });
        let mut joined = Box::pin(super::join_wayland_stop_worker(Some(worker)));
        assert!(futures_util::poll!(&mut joined).is_pending());
        send.send(()).unwrap();
        joined.await.unwrap();
    }

    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn temporary_stop_reuses_only_an_existing_stop_binding() {
        assert!(!clean_capture_shortcut_conflicts(&[]));
        assert!(!clean_capture_shortcut_conflicts(&[
            HotkeyAction::StopRecording
        ]));
        assert!(clean_capture_shortcut_conflicts(&[
            HotkeyAction::StartStudioRecording
        ]));
        assert!(clean_capture_shortcut_conflicts(&[
            HotkeyAction::StopRecording,
            HotkeyAction::StartStudioRecording
        ]));
    }

    const MODES: [Mode; 3] = [Mode::Studio, Mode::Instant, Mode::Screenshot];

    /// Every action against every selected mode (#3597): a shortcut tied to
    /// a mode runs in that mode, the generic ones follow the selected mode,
    /// and only the cycle shortcut changes it.
    #[test]
    fn every_shortcut_respects_the_selected_mode() {
        for selected in MODES {
            let recording = if selected == Mode::Instant {
                Mode::Instant
            } else {
                Mode::Studio
            };
            for (key, action) in ACTION_KEYS {
                let expected = match action {
                    HotkeyAction::StartRecording => ModePlan::Start(selected),
                    HotkeyAction::StartStudioRecording => ModePlan::Start(Mode::Studio),
                    HotkeyAction::StartInstantRecording => ModePlan::Start(Mode::Instant),
                    HotkeyAction::OpenRecordingPickerArea => {
                        ModePlan::Picker(TargetType::Area, recording)
                    }
                    HotkeyAction::OpenRecordingPickerWindow => {
                        ModePlan::Picker(TargetType::Window, recording)
                    }
                    HotkeyAction::OpenRecordingPickerDisplay => {
                        ModePlan::Picker(TargetType::Display, recording)
                    }
                    HotkeyAction::ScreenshotArea => {
                        ModePlan::Picker(TargetType::Area, Mode::Screenshot)
                    }
                    HotkeyAction::ScreenshotWindow => {
                        ModePlan::Picker(TargetType::Window, Mode::Screenshot)
                    }
                    HotkeyAction::ScreenshotDisplay
                    | HotkeyAction::Shot(_) => ModePlan::Capture,
                    HotkeyAction::CycleRecordingMode => ModePlan::Select(match selected {
                        Mode::Studio => Mode::Instant,
                        Mode::Instant => Mode::Screenshot,
                        Mode::Screenshot => Mode::Studio,
                    }),
                    HotkeyAction::StopRecording
                    | HotkeyAction::RestartRecording
                    | HotkeyAction::TogglePauseRecording
                    | HotkeyAction::OpenRecordingPicker
                    | HotkeyAction::AddRecordingMarker
                    | HotkeyAction::ToggleDrawing
                    | HotkeyAction::ToggleMeetingNotes
                    | HotkeyAction::OpenMeetingNotes
                    | HotkeyAction::NewNote
                    | HotkeyAction::CaptureTextWithLineBreaks
                    | HotkeyAction::CaptureTextWithoutLineBreaks
                    | HotkeyAction::PinLastScreenshot
                    | HotkeyAction::TogglePinsVisibility
                    | HotkeyAction::CloseAllPins => ModePlan::Unrelated,
                };
                assert_eq!(
                    mode_plan(action, selected),
                    expected,
                    "{key} in {selected:?}"
                );
                assert_eq!(
                    matches!(mode_plan(action, selected), ModePlan::Select(_)),
                    action == HotkeyAction::CycleRecordingMode,
                    "{key} in {selected:?}"
                );
            }
        }
    }

    /// The report's steps: Studio selected, "Screenshot an area", then
    /// "Record an area". The selected mode never moves, so the second
    /// shortcut still records.
    #[test]
    fn a_screenshot_shortcut_leaves_the_next_record_shortcut_recording() {
        let mut selected = Mode::Studio;
        for action in [
            HotkeyAction::ScreenshotArea,
            HotkeyAction::StartStudioRecording,
            HotkeyAction::StartInstantRecording,
            HotkeyAction::StartRecording,
        ] {
            if let ModePlan::Select(mode) = mode_plan(action, selected) {
                selected = mode;
            }
        }
        assert_eq!(selected, Mode::Studio);
        assert_eq!(
            mode_plan(HotkeyAction::OpenRecordingPickerArea, selected),
            ModePlan::Picker(TargetType::Area, Mode::Studio)
        );
    }

    /// Every store key the Tauri `HotkeyAction`'s camelCase serde produces
    /// maps to a variant here, and an unknown key registers nothing.
    #[test]
    fn action_keys_match_the_tauri_serde_names() {
        for key in [
            "startRecording",
            "startStudioRecording",
            "startInstantRecording",
            "stopRecording",
            "restartRecording",
            "togglePauseRecording",
            "cycleRecordingMode",
            "openRecordingPicker",
            "openRecordingPickerDisplay",
            "openRecordingPickerWindow",
            "openRecordingPickerArea",
            "screenshotDisplay",
            "screenshotWindow",
            "screenshotArea",
            "screenshotPreviousArea",
            "screenshotSelfTimer",
        ] {
            assert!(
                HotkeyAction::from_store_key(key).is_some(),
                "{key} should map to an action"
            );
        }
        assert_eq!(HotkeyAction::from_store_key("someFutureAction"), None);
        assert_eq!(
            HotkeyAction::from_store_key("addRecordingMarker"),
            Some(HotkeyAction::AddRecordingMarker)
        );
        assert_eq!(
            HotkeyAction::from_store_key("toggleMeetingNotes"),
            Some(HotkeyAction::ToggleMeetingNotes)
        );
        assert_eq!(
            HotkeyAction::from_store_key("openMeetingNotes"),
            Some(HotkeyAction::OpenMeetingNotes)
        );
        assert_eq!(
            HotkeyAction::from_store_key("toggleDesktopIcons"),
            Some(HotkeyAction::Shot(
                crate::screenshot_entry::ShotAction::ToggleDesktopIcons
            ))
        );
        for (key, action) in ACTION_KEYS {
            assert_eq!(action.store_key(), key);
        }
    }

    /// The newer screenshot slots parse from their own keys and never run
    /// a picker in a mode; the older three keep their variants.
    #[test]
    fn screenshot_slots_parse_and_capture_without_a_mode() {
        use crate::screenshot_entry::{ALL, ShotAction};
        for action in ALL {
            let hotkey = HotkeyAction::for_shot(action);
            assert_eq!(
                HotkeyAction::from_store_key(action.store_key()),
                Some(hotkey)
            );
            assert_eq!(hotkey.store_key(), action.store_key());
            assert_eq!(
                matches!(hotkey, HotkeyAction::Shot(_)),
                !action.is_legacy(),
                "{action:?}"
            );
            if !action.is_legacy() {
                for selected in MODES {
                    assert_eq!(mode_plan(hotkey, selected), ModePlan::Capture);
                }
            }
        }
        assert_eq!(
            HotkeyAction::for_shot(ShotAction::Area),
            HotkeyAction::ScreenshotArea
        );
    }

    fn window(id: &str) -> ScreenCaptureTarget {
        serde_json::from_value(serde_json::json!({ "variant": "window", "id": id })).unwrap()
    }

    fn display(id: &str) -> ScreenCaptureTarget {
        serde_json::from_value(serde_json::json!({ "variant": "display", "id": id })).unwrap()
    }

    fn display_id(id: &str) -> scap_targets::DisplayId {
        id.parse().unwrap()
    }

    fn same(a: &ScreenCaptureTarget, b: &ScreenCaptureTarget) -> bool {
        serde_json::to_value(a).unwrap() == serde_json::to_value(b).unwrap()
    }

    /// The store shape from the report: a Tauri-era window that no longer
    /// exists. The start must fall through to the pointer's display.
    #[test]
    fn a_stale_stored_window_falls_back_to_the_pointer_display() {
        let stored: ScreenCaptureTarget =
            serde_json::from_str(r#"{ "id": "7022", "variant": "window" }"#).unwrap();
        let picked = pick_hotkey_target(None, Some(stored), |_| false, || display_id("2"));
        assert!(same(&picked, &display("2")));
    }

    #[test]
    fn the_main_window_selection_wins_when_it_exists() {
        let picked = pick_hotkey_target(
            Some(window("11")),
            Some(window("22")),
            |_| true,
            || display_id("1"),
        );
        assert!(same(&picked, &window("11")));

        let picked = pick_hotkey_target(
            Some(window("11")),
            Some(window("22")),
            |target| same(target, &window("22")),
            || display_id("1"),
        );
        assert!(same(&picked, &window("22")));
    }

    #[test]
    fn the_last_target_is_used_when_nothing_is_selected() {
        let picked = pick_hotkey_target(None, Some(display("5")), |_| true, || display_id("1"));
        assert!(same(&picked, &display("5")));
    }

    #[test]
    fn a_stored_camera_only_target_never_starts_a_shortcut_recording() {
        let picked = pick_hotkey_target(
            None,
            Some(ScreenCaptureTarget::CameraOnly),
            |_| true,
            || display_id("3"),
        );
        assert!(same(&picked, &display("3")));
        let picked = pick_hotkey_target(
            Some(ScreenCaptureTarget::CameraOnly),
            None,
            |_| true,
            || display_id("3"),
        );
        assert!(matches!(picked, ScreenCaptureTarget::CameraOnly));
    }

    #[test]
    fn a_stored_audio_only_target_never_starts_a_shortcut_recording() {
        let picked = pick_hotkey_target(
            None,
            Some(ScreenCaptureTarget::AudioOnly),
            |_| true,
            || display_id("3"),
        );
        assert!(same(&picked, &display("3")));
        let picked = pick_hotkey_target(
            Some(ScreenCaptureTarget::AudioOnly),
            None,
            |_| true,
            || display_id("3"),
        );
        assert!(matches!(picked, ScreenCaptureTarget::AudioOnly));
    }

    /// What the main window writes on every start is what the shortcut reads
    /// back.
    #[test]
    fn the_saved_target_round_trips_through_the_store_shape() {
        for target in [window("7022"), display("1")] {
            let value = serde_json::to_value(&target).unwrap();
            let back: ScreenCaptureTarget = serde_json::from_value(value).unwrap();
            assert!(same(&back, &target));
        }
    }

    /// Against the real system: a window id that cannot exist is never
    /// treated as recordable.
    #[test]
    fn a_missing_window_is_not_live() {
        assert!(!target_is_live(&window("4294967294")));
    }

    /// Two actions on the same combo both fire on one press -- the Tauri
    /// handler loops the whole map (`hotkeys.rs:201-205` over there).
    #[test]
    fn a_shared_binding_fires_every_action_on_it() {
        let stop = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyS);
        let restart = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyS);
        let pause = HotKey::new(Some(Modifiers::META), Code::KeyP);
        assert_eq!(stop.id(), restart.id());

        let bindings = vec![
            (stop, HotkeyAction::StopRecording),
            (pause, HotkeyAction::TogglePauseRecording),
            (restart, HotkeyAction::RestartRecording),
        ];
        assert_eq!(
            actions_for(&bindings, stop.id()),
            vec![HotkeyAction::StopRecording, HotkeyAction::RestartRecording]
        );
        assert_eq!(
            actions_for(&bindings, pause.id()),
            vec![HotkeyAction::TogglePauseRecording]
        );
    }

    /// GNOME answers an approved bind with `ShortcutsChanged` carrying the
    /// same shortcut; 0.6.1 treated that as a lost Stop control and blocked
    /// every Wayland recording on GNOME 50.
    #[test]
    fn shortcuts_changed_after_bind_keeps_the_stop_control() {
        let id = RECORDING_STOP_SHORTCUT_ID;
        assert_eq!(
            shortcut_change([(id, "Shift+Ctrl+F9")], id),
            ShortcutChange::Relabel("Shift+Ctrl+F9".into())
        );
        assert_eq!(shortcut_change([(id, "  ")], id), ShortcutChange::Unchanged);
        assert_eq!(shortcut_change([], id), ShortcutChange::Unchanged);
        assert_eq!(
            shortcut_change([("cap-recording-stop-0", "F9")], id),
            ShortcutChange::Removed
        );
        assert_eq!(
            shortcut_change([("other", "F8"), (id, "F9")], id),
            ShortcutChange::Relabel("F9".into())
        );
    }

    /// GNOME stores an approval under the shortcut's id. 0.6.3 asked for a
    /// new id on every recording, so GNOME showed its approval dialog before
    /// each one; the id must not change between recordings or releases.
    #[test]
    fn every_recording_asks_for_the_already_approved_stop_shortcut() {
        assert_eq!(RECORDING_STOP_SHORTCUT_ID, "cap-recording-stop");
    }

    #[test]
    fn portal_trigger_descriptions_read_the_same_on_every_desktop() {
        assert_eq!(
            readable_trigger("Press <Shift><Control>F9"),
            "Shift+Ctrl+F9"
        );
        assert_eq!(readable_trigger("<Primary><Alt>r"), "Ctrl+Alt+r");
        assert_eq!(readable_trigger("Ctrl+Shift+F9"), "Ctrl+Shift+F9");
        assert_eq!(readable_trigger("  press F9 "), "F9");
        assert_eq!(readable_trigger("<Super"), "<Super");
        assert_eq!(readable_trigger("Pressure"), "Pressure");
    }

    /// Why the Tauri handler's ⌘, special case is not reproduced (see
    /// [`dispatch_id`]): registration rewrites META into SUPER, so its
    /// `mods == Modifiers::META` guard can never hold.
    #[test]
    fn registration_never_leaves_meta_in_the_modifiers() {
        let settings = HotKey::new(Some(Modifiers::META), Code::Comma);
        assert!(!settings.mods.contains(Modifiers::META));
        assert!(settings.mods.contains(Modifiers::SUPER));
    }
}
