//! "Use System Default Shortcuts...": put Cap's screenshots on ⇧⌘3, ⇧⌘4 and
//! (if asked) ⇧⌘5, check whether macOS still owns those keys, and walk the
//! user through turning the macOS ones off. Also the combos macOS keeps for
//! itself, which Settings refuses to record.

use std::sync::Mutex;

use gpui::{App, Task};
use serde_json::{Map, Value};

use crate::{
    hotkeys,
    i18n::tr,
    screenshot_entry::{self, ShotAction},
    store::{self, Hotkey},
};

fn combo(code: &str, meta: bool, ctrl: bool, alt: bool, shift: bool) -> Hotkey {
    Hotkey {
        code: code.into(),
        meta,
        ctrl,
        alt,
        shift,
    }
}

fn shift_cmd(digit: &str) -> Hotkey {
    combo(digit, true, false, false, true)
}

/// The slots "Use System Default Shortcuts..." fills without asking.
pub fn system_defaults() -> [(ShotAction, Hotkey); 2] {
    [
        (ShotAction::Area, shift_cmd("Digit4")),
        (ShotAction::Fullscreen, shift_cmd("Digit3")),
    ]
}

/// The one it asks about first.
pub fn all_in_one_default() -> (ShotAction, Hotkey) {
    (ShotAction::AllInOne, shift_cmd("Digit5"))
}

/// The button only exists where Cap can take the system's screenshot keys
/// over: macOS. Windows keeps Print Screen for the Snipping Tool by default
/// and Linux desktops bind their own, so there it is hidden.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// Bind `action` to `hotkey`, taking the keys off every other action that had
/// them so one press runs one thing.
pub fn assign(bindings: &mut Map<String, Value>, action: ShotAction, hotkey: &Hotkey) {
    let key = action.store_key();
    bindings.retain(|other, value| {
        other == key || store::hotkey_from_value(value).as_ref() != Some(hotkey)
    });
    if let Ok(value) = serde_json::to_value(hotkey) {
        bindings.insert(key.to_string(), value);
    }
}

fn save(bindings: &Map<String, Value>, cx: &mut App) {
    if !store::set_hotkeys_raw(bindings) {
        tracing::warn!("saving the hotkeys store failed");
    }
    hotkeys::reload(cx);
    crate::app_windows::reload_main_screenshot_prefs(cx);
    crate::tray::refresh_menu(cx);
    cx.refresh_windows();
}

// -- What macOS still owns ---------------------------------------------------

/// The macOS screenshot shortcuts, by their `com.apple.symbolichotkeys` id,
/// with the keys they use out of the box.
const MACOS_SCREENSHOT_IDS: [(&str, &str, bool); 5] = [
    ("28", "Digit3", false),
    ("29", "Digit3", true),
    ("30", "Digit4", false),
    ("31", "Digit4", true),
    ("184", "Digit5", false),
];

/// macOS virtual key codes for the keys a screenshot shortcut can sit on.
fn code_for_mac_keycode(keycode: u64) -> Option<&'static str> {
    const KEYS: [(u64, &str); 36] = [
        (0, "KeyA"),
        (1, "KeyS"),
        (2, "KeyD"),
        (3, "KeyF"),
        (4, "KeyH"),
        (5, "KeyG"),
        (6, "KeyZ"),
        (7, "KeyX"),
        (8, "KeyC"),
        (9, "KeyV"),
        (11, "KeyB"),
        (12, "KeyQ"),
        (13, "KeyW"),
        (14, "KeyE"),
        (15, "KeyR"),
        (16, "KeyY"),
        (17, "KeyT"),
        (18, "Digit1"),
        (19, "Digit2"),
        (20, "Digit3"),
        (21, "Digit4"),
        (22, "Digit6"),
        (23, "Digit5"),
        (25, "Digit9"),
        (26, "Digit7"),
        (28, "Digit8"),
        (29, "Digit0"),
        (31, "KeyO"),
        (32, "KeyU"),
        (34, "KeyI"),
        (35, "KeyP"),
        (37, "KeyL"),
        (38, "KeyJ"),
        (40, "KeyK"),
        (45, "KeyN"),
        (46, "KeyM"),
    ];
    KEYS.iter()
        .find(|(code, _)| *code == keycode)
        .map(|(_, name)| *name)
}

/// The combos the macOS screenshot shortcuts hold right now, from
/// `com.apple.symbolichotkeys` as JSON. A shortcut with no entry has never
/// been changed, so it is on with its default keys.
pub fn macos_owned_combos(prefs: &Value) -> Vec<Hotkey> {
    let table = prefs.get("AppleSymbolicHotKeys");
    MACOS_SCREENSHOT_IDS
        .iter()
        .filter_map(|(id, default_code, copies)| {
            let entry = table.and_then(|table| table.get(*id));
            let enabled = entry
                .and_then(|entry| entry.get("enabled"))
                .is_none_or(|enabled| {
                    enabled
                        .as_bool()
                        .unwrap_or_else(|| enabled.as_i64().is_some_and(|value| value != 0))
                });
            if !enabled {
                return None;
            }
            let parameters = entry
                .and_then(|entry| entry.pointer("/value/parameters"))
                .and_then(Value::as_array);
            let custom = parameters.and_then(|parameters| {
                let keycode = parameters.get(1)?.as_u64()?;
                let flags = parameters.get(2)?.as_u64()?;
                Some(Hotkey {
                    code: code_for_mac_keycode(keycode)?.into(),
                    shift: flags & 0x2_0000 != 0,
                    ctrl: flags & 0x4_0000 != 0,
                    alt: flags & 0x8_0000 != 0,
                    meta: flags & 0x10_0000 != 0,
                })
            });
            Some(custom.unwrap_or_else(|| combo(default_code, true, *copies, false, true)))
        })
        .collect()
}

static MACOS_OWNED: Mutex<Vec<Hotkey>> = Mutex::new(Vec::new());

/// The last read of what macOS owns. Settings reads this on every render, so
/// it never spawns anything itself; [`refresh_macos_owned`] does.
pub fn macos_owned() -> Vec<Hotkey> {
    MACOS_OWNED
        .lock()
        .map(|owned| owned.clone())
        .unwrap_or_default()
}

/// Whether macOS still answers `hotkey` itself, so Cap never sees it.
pub fn owned_by_macos(hotkey: &Hotkey) -> bool {
    MACOS_OWNED
        .lock()
        .is_ok_and(|owned| owned.contains(hotkey))
}

#[cfg(target_os = "macos")]
fn read_macos_owned() -> Vec<Hotkey> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    // `defaults export` goes through cfprefsd, so it sees a change the
    // moment System Settings makes it; the plist file can lag behind.
    let exported = Command::new("/usr/bin/defaults")
        .args(["export", "com.apple.symbolichotkeys", "-"])
        .output();
    let plist = match exported {
        Ok(output) if output.status.success() => output.stdout,
        _ => return macos_owned_combos(&Value::Null),
    };
    let json = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(&plist)?;
            }
            child.wait_with_output()
        });
    let prefs = json
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<Value>(&output.stdout).ok())
        .unwrap_or(Value::Null);
    macos_owned_combos(&prefs)
}

#[cfg(not(target_os = "macos"))]
fn read_macos_owned() -> Vec<Hotkey> {
    Vec::new()
}

pub fn refresh_macos_owned(cx: &mut App) -> Task<()> {
    let read = cx.background_executor().spawn(async { read_macos_owned() });
    cx.spawn(async move |cx| {
        let owned = read.await;
        let changed = MACOS_OWNED
            .lock()
            .map(|mut slot| {
                let changed = *slot != owned;
                *slot = owned;
                changed
            })
            .unwrap_or(false);
        if changed {
            cx.update(|cx| cx.refresh_windows());
        }
    })
}

/// Whether any of Cap's shortcuts sits on keys macOS still answers.
pub fn any_binding_owned_by_macos(bindings: &Map<String, Value>) -> bool {
    let owned = macos_owned();
    bindings
        .values()
        .filter_map(store::hotkey_from_value)
        .any(|hotkey| owned.contains(&hotkey))
}

// -- Combos macOS keeps --------------------------------------------------------

/// System combos a global shortcut would take from every app, or never get:
/// app switching, Spotlight, input sources, Force Quit, lock, log out, quit,
/// and Mission Control's Spaces keys.
pub fn reserved_by_macos(hotkey: &Hotkey) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    reserved_combos().contains(hotkey)
}

fn reserved_combos() -> [Hotkey; 14] {
    [
        combo("Tab", true, false, false, false),
        combo("Tab", true, false, false, true),
        combo("Space", true, false, false, false),
        combo("Space", true, false, true, false),
        combo("Space", true, true, false, false),
        combo("Space", false, true, false, false),
        combo("KeyQ", true, false, false, false),
        combo("KeyQ", true, true, false, false),
        combo("KeyQ", true, false, false, true),
        combo("KeyQ", true, false, true, true),
        combo("ArrowUp", false, true, false, false),
        combo("ArrowDown", false, true, false, false),
        combo("ArrowLeft", false, true, false, false),
        combo("ArrowRight", false, true, false, false),
    ]
}

// -- The flow ------------------------------------------------------------------

/// System Settings › Keyboard. macOS has no public link to the Screenshots
/// list inside Keyboard Shortcuts, so the steps start one level up.
pub const KEYBOARD_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Keyboard-Settings.extension";

/// Bind the defaults, offer ⇧⌘5 for All-In-One, then check macOS and show
/// the steps if it still owns the keys. The dialogs are modal, so this runs
/// from a task with no borrow held. Resolves when the flow is over.
pub fn run(cx: &mut App) -> Task<()> {
    let mut bindings = store::hotkeys_raw();
    for (action, hotkey) in system_defaults() {
        assign(&mut bindings, action, &hotkey);
    }
    save(&bindings, cx);
    tracing::info!("screenshot shortcuts set to the system defaults");

    let (all_in_one, all_in_one_keys) = all_in_one_default();
    let offer_all_in_one = screenshot_entry::available(all_in_one, cx)
        && bindings
            .get(all_in_one.store_key())
            .and_then(store::hotkey_from_value)
            .as_ref()
            != Some(&all_in_one_keys);
    let read = cx.background_executor().spawn(async { read_macos_owned() });

    cx.spawn(async move |cx| {
        crate::platform::activate_app();
        if offer_all_in_one
            && crate::platform::confirm_dialog(
                tr::shot_entry::defaults::all_in_one_title(),
                tr::shot_entry::defaults::all_in_one_message(),
                tr::shot_entry::defaults::all_in_one_accept(),
                tr::shot_entry::defaults::all_in_one_cancel(),
                false,
            )
        {
            cx.update(|cx| {
                let mut bindings = store::hotkeys_raw();
                assign(&mut bindings, all_in_one, &all_in_one_keys);
                save(&bindings, cx);
            });
        }

        let owned = read.await;
        if let Ok(mut slot) = MACOS_OWNED.lock() {
            *slot = owned.clone();
        }
        let bindings = store::hotkeys_raw();
        let blocked = bindings
            .values()
            .filter_map(store::hotkey_from_value)
            .any(|hotkey| owned.contains(&hotkey));
        if blocked {
            show_steps(cx).await;
        } else {
            crate::platform::alert_dialog(
                tr::shot_entry::defaults::ready_title(),
                tr::shot_entry::defaults::ready_message(),
            );
        }
        cx.update(|cx| cx.refresh_windows());
    })
}

/// The step-by-step dialog, with a button that opens System Settings.
pub async fn show_steps(cx: &mut gpui::AsyncApp) {
    if crate::platform::confirm_dialog(
        tr::shot_entry::defaults::steps_title(),
        tr::shot_entry::defaults::steps_message(),
        tr::shot_entry::defaults::open_settings(),
        tr::shot_entry::defaults::later(),
        false,
    ) {
        cx.update(|cx| cx.open_url(KEYBOARD_SETTINGS_URL));
    }
}

/// The settings banner's "Show me how" button.
pub fn show_steps_from(cx: &mut App) {
    cx.spawn(async move |cx| show_steps(cx).await).detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bound(bindings: &Map<String, Value>, key: &str) -> Option<Hotkey> {
        bindings.get(key).and_then(store::hotkey_from_value)
    }

    #[test]
    fn system_defaults_put_area_on_4_and_fullscreen_on_3() {
        let mut bindings = Map::new();
        for (action, hotkey) in system_defaults() {
            assign(&mut bindings, action, &hotkey);
        }
        assert_eq!(bound(&bindings, "screenshotArea"), Some(shift_cmd("Digit4")));
        assert_eq!(
            bound(&bindings, "screenshotDisplay"),
            Some(shift_cmd("Digit3"))
        );
        assert_eq!(bindings.len(), 2);
        let (action, keys) = all_in_one_default();
        assert_eq!(action.store_key(), "screenshotAllInOne");
        assert_eq!(keys, shift_cmd("Digit5"));
    }

    /// Keys another action had move to the screenshot slot; everything else
    /// stays as it was.
    #[test]
    fn defaults_take_their_keys_off_other_actions_only() {
        let mut bindings = Map::new();
        bindings.insert(
            "startStudioRecording".into(),
            serde_json::to_value(shift_cmd("Digit4")).unwrap(),
        );
        bindings.insert(
            "stopRecording".into(),
            serde_json::to_value(shift_cmd("Digit9")).unwrap(),
        );
        bindings.insert("someFutureAction".into(), json!({"code": "KeyZ"}));
        for (action, hotkey) in system_defaults() {
            assign(&mut bindings, action, &hotkey);
        }
        assert_eq!(bound(&bindings, "startStudioRecording"), None);
        assert_eq!(bound(&bindings, "stopRecording"), Some(shift_cmd("Digit9")));
        assert!(bindings.contains_key("someFutureAction"));
        assert_eq!(bound(&bindings, "screenshotArea"), Some(shift_cmd("Digit4")));
    }

    #[test]
    fn assigning_twice_is_a_no_op() {
        let mut bindings = Map::new();
        assign(&mut bindings, ShotAction::Area, &shift_cmd("Digit4"));
        let before = bindings.clone();
        assign(&mut bindings, ShotAction::Area, &shift_cmd("Digit4"));
        assert_eq!(bindings, before);
    }

    #[test]
    fn untouched_macos_prefs_own_every_screenshot_key() {
        let owned = macos_owned_combos(&Value::Null);
        assert_eq!(owned.len(), 5);
        assert!(owned.contains(&shift_cmd("Digit3")));
        assert!(owned.contains(&shift_cmd("Digit4")));
        assert!(owned.contains(&shift_cmd("Digit5")));
        assert!(owned.contains(&combo("Digit4", true, true, false, true)));
    }

    #[test]
    fn disabled_macos_shortcuts_are_free() {
        let prefs = json!({"AppleSymbolicHotKeys": {
            "28": {"enabled": false},
            "29": {"enabled": 0},
            "30": {"enabled": false, "value": {"parameters": [52, 21, 1179648], "type": "standard"}},
            "31": {"enabled": false},
            "184": {"enabled": false},
        }});
        assert!(macos_owned_combos(&prefs).is_empty());
    }

    #[test]
    fn remapped_macos_shortcuts_are_read_from_their_parameters() {
        // ⌥⌘S on the area shortcut: keycode 1 is S, 0x180000 is ⌥⌘.
        let prefs = json!({"AppleSymbolicHotKeys": {
            "28": {"enabled": false},
            "29": {"enabled": false},
            "30": {"enabled": true, "value": {"parameters": [115, 1, 1572864], "type": "standard"}},
            "31": {"enabled": false},
            "184": {"enabled": true},
        }});
        assert_eq!(
            macos_owned_combos(&prefs),
            vec![combo("KeyS", true, false, true, false), shift_cmd("Digit5")]
        );
    }

    #[test]
    fn reserved_combos_are_only_reserved_on_macos() {
        let cmd_tab = combo("Tab", true, false, false, false);
        assert_eq!(reserved_by_macos(&cmd_tab), cfg!(target_os = "macos"));
        assert!(!reserved_by_macos(&shift_cmd("Digit4")));
        assert!(!reserved_by_macos(&combo("KeyR", true, false, false, true)));
    }
}
