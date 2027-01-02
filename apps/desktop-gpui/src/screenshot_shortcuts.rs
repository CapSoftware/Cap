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

pub fn system_defaults() -> [(ShotAction, Hotkey); 2] {
    [
        (ShotAction::Area, shift_cmd("Digit4")),
        (ShotAction::Fullscreen, shift_cmd("Digit3")),
    ]
}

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

/// Returns whether the store took the bindings; the registrations reload
/// from the store either way.
pub(crate) fn save(bindings: &Map<String, Value>, cx: &mut App) -> bool {
    let saved = store::set_hotkeys_raw(bindings);
    if !saved {
        tracing::warn!("saving the hotkeys store failed");
    }
    hotkeys::reload(cx);
    crate::app_windows::reload_main_screenshot_prefs(cx);
    crate::tray::refresh_menu(cx);
    cx.refresh_windows();
    saved
}

/// The macOS screenshot shortcuts, by their `com.apple.symbolichotkeys` id,
/// with the keys they use out of the box.
#[cfg(any(target_os = "macos", test))]
const MACOS_SCREENSHOT_IDS: [(&str, &str, bool); 5] = [
    ("28", "Digit3", false),
    ("29", "Digit3", true),
    ("30", "Digit4", false),
    ("31", "Digit4", true),
    ("184", "Digit5", false),
];

#[cfg(any(target_os = "macos", test))]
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

#[cfg(test)]
pub fn macos_owned_combos(prefs: &Value) -> Vec<Hotkey> {
    let table = prefs.get("AppleSymbolicHotKeys");
    MACOS_SCREENSHOT_IDS
        .iter()
        .filter_map(|(id, default_code, copies)| {
            let entry = table.and_then(|table| table.get(*id));
            let enabled = entry
                .and_then(|entry| entry.get("enabled"))
                .is_none_or(flag);
            if !enabled {
                return None;
            }
            let parameters = entry
                .and_then(|entry| entry.pointer("/value/parameters"))
                .and_then(Value::as_array);
            let custom = parameters.and_then(|parameters| {
                let keycode = number(parameters.get(1)?)?;
                let flags = number(parameters.get(2)?)?;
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

#[cfg(test)]
fn flag(value: &Value) -> bool {
    match value {
        Value::Bool(on) => *on,
        Value::Number(number) => number.as_i64().is_some_and(|value| value != 0),
        Value::String(text) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "1" | "yes" | "true"
        ),
        _ => false,
    }
}

#[cfg(test)]
fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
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

pub fn owned_by_macos(hotkey: &Hotkey) -> bool {
    MACOS_OWNED
        .lock()
        .is_ok_and(|owned| owned.contains(hotkey))
}

#[cfg(target_os = "macos")]
fn cf_dict_get(
    dict: &core_foundation::dictionary::CFDictionary,
    key: &str,
) -> Option<core_foundation::base::CFType> {
    use core_foundation::base::{CFType, TCFType as _};
    use core_foundation::string::CFString;

    let key = CFString::new(key);
    let value = dict.find(key.as_concrete_TypeRef().cast::<std::ffi::c_void>())?;
    let ptr = *value;
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CFType::wrap_under_get_rule(ptr) })
}

#[cfg(target_os = "macos")]
fn cf_array_get(
    array: &core_foundation::array::CFArray,
    index: isize,
) -> Option<core_foundation::base::CFType> {
    use core_foundation::base::{CFType, TCFType as _};

    let value = array.get(index)?;
    let ptr = *value;
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CFType::wrap_under_get_rule(ptr) })
}

#[cfg(target_os = "macos")]
fn cf_flag(value: &core_foundation::base::CFType) -> bool {
    use core_foundation::boolean::CFBoolean;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;

    if let Some(on) = value.downcast::<CFBoolean>() {
        return bool::from(on);
    }
    if let Some(number) = value.downcast::<CFNumber>() {
        return number.to_i64().is_some_and(|n| n != 0);
    }
    if let Some(text) = value.downcast::<CFString>() {
        return matches!(
            text.to_string().trim().to_ascii_lowercase().as_str(),
            "1" | "yes" | "true"
        );
    }
    false
}

#[cfg(target_os = "macos")]
fn cf_number(value: &core_foundation::base::CFType) -> Option<u64> {
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;

    if let Some(number) = value.downcast::<CFNumber>() {
        return number.to_i64().and_then(|n| u64::try_from(n).ok());
    }
    value
        .downcast::<CFString>()?
        .to_string()
        .trim()
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
fn macos_owned_combos_from_cf_dict(
    table: Option<&core_foundation::dictionary::CFDictionary>,
) -> Vec<Hotkey> {
    use core_foundation::array::CFArray;
    use core_foundation::dictionary::CFDictionary;

    MACOS_SCREENSHOT_IDS
        .iter()
        .filter_map(|(id, default_code, copies)| {
            let entry = table
                .and_then(|table| cf_dict_get(table, id))
                .and_then(|value| value.downcast::<CFDictionary>());
            let enabled = entry
                .as_ref()
                .and_then(|entry| cf_dict_get(entry, "enabled"))
                .is_none_or(|value| cf_flag(&value));
            if !enabled {
                return None;
            }
            let parameters = entry
                .as_ref()
                .and_then(|entry| cf_dict_get(entry, "value"))
                .and_then(|value| value.downcast::<CFDictionary>())
                .and_then(|value| cf_dict_get(&value, "parameters"))
                .and_then(|value| value.downcast::<CFArray>());
            let custom = parameters.and_then(|parameters| {
                let keycode = cf_number(&cf_array_get(&parameters, 1)?)?;
                let flags = cf_number(&cf_array_get(&parameters, 2)?)?;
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

#[cfg(target_os = "macos")]
pub(crate) fn read_macos_owned() -> Vec<Hotkey> {
    use core_foundation::dictionary::CFDictionary;

    let table = crate::macos_imageio::copy_app_preference_value(
        "com.apple.symbolichotkeys",
        "AppleSymbolicHotKeys",
    )
    .and_then(|value| value.downcast::<CFDictionary>());
    macos_owned_combos_from_cf_dict(table.as_ref())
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

/// Cap binds these only once macOS has let go of them, so holding both means
/// the setup is done.
pub fn holds_system_defaults(bindings: &Map<String, Value>) -> bool {
    system_defaults().iter().all(|(action, hotkey)| {
        bindings
            .get(action.store_key())
            .and_then(store::hotkey_from_value)
            .as_ref()
            == Some(hotkey)
    })
}

fn system_keys() -> [Hotkey; 3] {
    [
        shift_cmd("Digit3"),
        shift_cmd("Digit4"),
        shift_cmd("Digit5"),
    ]
}

pub fn holds_any_system_key(bindings: &Map<String, Value>) -> bool {
    let keys = system_keys();
    bindings
        .values()
        .filter_map(store::hotkey_from_value)
        .any(|hotkey| keys.contains(&hotkey))
}

pub fn release_system_keys(bindings: &mut Map<String, Value>) -> bool {
    let keys = system_keys();
    let before = bindings.len();
    bindings.retain(|_, value| {
        store::hotkey_from_value(value).is_none_or(|hotkey| !keys.contains(&hotkey))
    });
    bindings.len() != before
}

/// Cap never changes the macOS setting itself: it opens the keyboard
/// shortcuts pane so the person can turn the macOS ones back on.
pub fn give_back(cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        // The dialog runs its own modal loop: keep it out of any gpui borrow.
        if !crate::platform::confirm_dialog(
            tr::shot_entry::shortcuts::give_back_title(),
            tr::shot_entry::shortcuts::give_back_message(),
            tr::shot_entry::shortcuts::give_back_confirm(),
            tr::shot_entry::shortcuts::restore_cancel(),
            false,
        ) {
            return;
        }
        let released = cx.update(|cx| {
            let mut bindings = store::hotkeys_raw();
            !release_system_keys(&mut bindings) || save(&bindings, cx)
        });
        if !released {
            crate::platform::alert_dialog(
                tr::shot_entry::shortcuts::give_back_failed_title(),
                tr::shot_entry::shortcuts::give_back_failed_message(),
            );
            return;
        }
        tracing::info!("screenshot shortcuts given back to macOS");
        cx.update(|cx| cx.open_url(KEYBOARD_SETTINGS_URL));
    })
}

pub fn any_binding_owned_by_macos(bindings: &Map<String, Value>) -> bool {
    let owned = macos_owned();
    bindings
        .values()
        .filter_map(store::hotkey_from_value)
        .any(|hotkey| owned.contains(&hotkey))
}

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

/// Opens System Settings › Keyboard with its Keyboard Shortcuts sheet up,
/// where the Screenshots list is (checked on macOS 27).
pub const KEYBOARD_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Keyboard-Settings.extension?Shortcuts";

/// What Use Cap leads to once macOS has been checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterCheck {
    /// The keys are free: Cap takes them and the window closes.
    TakeKeys,
    /// macOS still has them: open the keyboard shortcuts pane and wait.
    ShowSteps,
    /// Pressed again while waiting: "macOS shortcuts are still on", stay.
    Warn,
}

pub fn after_check(on_steps: bool, keys_free: bool) -> AfterCheck {
    match (keys_free, on_steps) {
        (true, _) => AfterCheck::TakeKeys,
        (false, false) => AfterCheck::ShowSteps,
        (false, true) => AfterCheck::Warn,
    }
}

/// Whether none of the keys Cap is about to take is still answered by macOS.
pub fn keys_free(owned: &[Hotkey]) -> bool {
    system_defaults()
        .iter()
        .all(|(_, hotkey)| !owned.contains(hotkey))
}

/// ⇧⌘5 is last in the macOS list, so people who untick top to bottom free
/// ⇧⌘3 and ⇧⌘4 first. While Quick Capture could still take ⇧⌘5 and macOS
/// holds it, the card gives them a moment to reach it before finishing.
pub fn waits_for_all_in_one_key(owned: &[Hotkey], cx: &App) -> bool {
    let (all_in_one, keys) = all_in_one_default();
    owned.contains(&keys)
        && screenshot_entry::available(all_in_one, cx)
        && store::hotkeys_raw()
            .get(all_in_one.store_key())
            .and_then(store::hotkey_from_value)
            .as_ref()
            != Some(&keys)
}

/// Read what macOS owns off the main thread, and remember it for Settings.
pub fn read_owned_task(cx: &App) -> Task<Vec<Hotkey>> {
    cx.background_executor().spawn(async {
        let owned = read_macos_owned();
        if let Ok(mut slot) = MACOS_OWNED.lock() {
            *slot = owned.clone();
        }
        owned
    })
}

/// "Shortcuts not disabled": a caution alert attached to the steps window,
/// which macOS draws centred over it. Falls back to an app-modal alert when
/// no window is key. Called from a task with no borrow held.
#[cfg(target_os = "macos")]
pub fn warn_not_disabled() {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    /// `NSAlertStyleWarning`, an `NSUInteger`.
    const WARNING: usize = 0;

    unsafe {
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let title = NSString::from_str(tr::shot_entry::defaults::not_disabled_title());
        let message = NSString::from_str(tr::shot_entry::shortcuts::not_disabled());
        let _: () = msg_send![&*alert, setMessageText: &*title];
        let _: () = msg_send![&*alert, setInformativeText: &*message];
        let _: () = msg_send![&*alert, setAlertStyle: WARNING];
        let caution: *mut AnyObject =
            msg_send![class!(NSImage), imageNamed: &*NSString::from_str("NSCaution")];
        if !caution.is_null() {
            let _: () = msg_send![&*alert, setIcon: caution];
        }
        let ok = NSString::from_str(tr::shot_entry::defaults::ok());
        let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*ok];
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let key: *mut AnyObject = msg_send![app, keyWindow];
        if key.is_null() {
            let _: isize = msg_send![&*alert, runModal];
        } else {
            let done = block2::RcBlock::new(|_response: isize| {});
            let _: () = msg_send![
                &*alert,
                beginSheetModalForWindow: key,
                completionHandler: &*done
            ];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn warn_not_disabled() {}

/// Done passed: Capture Area on ⇧⌘4 and Capture Fullscreen on ⇧⌘3. Returns
/// whether to offer ⇧⌘5 for All-In-One, which waits until macOS has let go
/// of that key too; otherwise Cap would hold a binding the screenshot
/// toolbar still answers.
pub fn assign_system_defaults(cx: &mut App) -> bool {
    let mut bindings = store::hotkeys_raw();
    for (action, hotkey) in system_defaults() {
        assign(&mut bindings, action, &hotkey);
    }
    save(&bindings, cx);
    tracing::info!("screenshot shortcuts set to the system defaults");

    let (all_in_one, all_in_one_keys) = all_in_one_default();
    screenshot_entry::available(all_in_one, cx)
        && !owned_by_macos(&all_in_one_keys)
        && bindings
            .get(all_in_one.store_key())
            .and_then(store::hotkey_from_value)
            .as_ref()
            != Some(&all_in_one_keys)
}

pub fn assign_all_in_one(cx: &mut App) {
    let (all_in_one, keys) = all_in_one_default();
    let mut bindings = store::hotkeys_raw();
    assign(&mut bindings, all_in_one, &keys);
    save(&bindings, cx);
}

/// The login box's answer applies only once both keys were saved and
/// registered; Open at login is offered for keys that work.
pub fn after_keys_taken(choice: Option<bool>, cx: &mut App) {
    let unavailable = hotkeys::unavailable_actions(cx);
    let live = holds_system_defaults(&store::hotkeys_raw())
        && system_defaults()
            .iter()
            .all(|(action, _)| !unavailable.contains(&action.store_key()));
    if live {
        crate::login_item::after_keys(choice, cx);
    }
}

/// The ⇧⌘5 question as a sheet on the key window (the steps window), or an
/// app-modal alert when no window is key. The answer arrives on the
/// receiver; a closed channel means no.
#[cfg(target_os = "macos")]
pub fn ask_all_in_one(parent: Option<&gpui::Window>) -> flume::Receiver<bool> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    /// `NSAlertFirstButtonReturn`.
    const FIRST: isize = 1000;

    let (answer, answered) = flume::bounded(1);
    unsafe {
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let title = NSString::from_str(tr::shot_entry::defaults::all_in_one_title());
        let message = NSString::from_str(tr::shot_entry::defaults::all_in_one_message());
        let _: () = msg_send![&*alert, setMessageText: &*title];
        let _: () = msg_send![&*alert, setInformativeText: &*message];
        for label in [
            tr::shot_entry::defaults::all_in_one_accept(),
            tr::shot_entry::defaults::all_in_one_cancel(),
        ] {
            let _: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(label)];
        }
        // A sheet on the card that asks, so it shows wherever the card is,
        // even while another app is in front.
        let parent = parent.and_then(crate::platform::ns_window);
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let key: *mut AnyObject = match &parent {
            Some(window) => Retained::as_ptr(window).cast::<AnyObject>().cast_mut(),
            None => msg_send![app, keyWindow],
        };
        if key.is_null() {
            let response: isize = msg_send![&*alert, runModal];
            let _ = answer.send(response == FIRST);
        } else {
            let done = block2::RcBlock::new(move |response: isize| {
                let _ = answer.send(response == FIRST);
            });
            let _: () = msg_send![
                &*alert,
                beginSheetModalForWindow: key,
                completionHandler: &*done
            ];
        }
    }
    answered
}

#[cfg(not(target_os = "macos"))]
pub fn ask_all_in_one(_parent: Option<&gpui::Window>) -> flume::Receiver<bool> {
    flume::bounded(1).1
}

/// The keys were already free (onboarding): take them and ask about ⇧⌘5,
/// dropping `closed` once the flow is over.
fn take_keys(closed: Option<flume::Sender<()>>, cx: &mut App) {
    let choice = crate::login_item::take_choice();
    let offer = assign_system_defaults(cx);
    let answered = offer.then(|| ask_all_in_one(None));
    cx.spawn(async move |cx| {
        if let Some(answered) = answered
            && answered.recv_async().await.unwrap_or(false)
        {
            cx.update(assign_all_in_one);
        }
        cx.update(|cx| {
            cx.refresh_windows();
            after_keys_taken(choice, cx);
        });
        drop(closed);
    })
    .detach();
}

/// "Use ⇧⌘3 and ⇧⌘4…": the card asks first (`ask`), and Cap takes the keys
/// only once macOS has let go of them. "Not Now" and "Later" change nothing.
/// Onboarding has already asked, so it takes free keys at once, or opens the
/// card on the keyboard shortcuts pane and finishes when they are free. The
/// task ends when the flow is over.
pub fn run(ask: bool, cx: &mut App) -> Task<()> {
    use crate::screenshot_tool_window::{Page, open};

    if ask {
        return open(Page::Intro, true, cx);
    }
    let read = read_owned_task(cx);
    cx.spawn(async move |cx| {
        let free = keys_free(&read.await);
        let (done, finished) = flume::bounded::<()>(1);
        let window = cx.update(|cx| {
            if free {
                take_keys(Some(done), cx);
                None
            } else {
                let window = open(Page::Steps, true, cx);
                crate::screenshot_tool_window::wait_for_keys(cx);
                Some(window)
            }
        });
        match window {
            Some(window) => window.await,
            None => {
                let _ = finished.recv_async().await;
            }
        }
    })
}

/// The settings notice's "Show me how": the card on the keyboard shortcuts
/// pane, bindings untouched.
pub fn show_steps_from(cx: &mut App) {
    crate::screenshot_tool_window::open(crate::screenshot_tool_window::Page::Steps, false, cx)
        .detach();
    crate::screenshot_tool_window::wait_for_keys(cx);
}

/// `CAP_GPUI_DEMO_SHORTCUTS=1` (debug builds): the menu with its shortcuts,
/// Settings › Shortcuts with a search, the system default flow, then the
/// menu again. The dialogs wait for Return like any modal alert.
#[cfg(debug_assertions)]
pub fn demo_from_env(cx: &mut App) {
    use std::time::Duration;

    use crate::settings_window::Page;

    let mode = std::env::var("CAP_GPUI_DEMO_SHORTCUTS").unwrap_or_default();
    // `intro`, `steps` and `warn` open one surface and leave it up, for stills.
    if let Some(page) = match mode.as_str() {
        "intro" => Some(crate::screenshot_tool_window::Page::Intro),
        "steps" | "warn" => Some(crate::screenshot_tool_window::Page::Steps),
        _ => None,
    } {
        let warn = mode == "warn";
        cx.spawn(async move |cx| {
            let executor = cx.background_executor().clone();
            executor.timer(Duration::from_secs(3)).await;
            let window = cx.update(|cx| crate::screenshot_tool_window::open(page, false, cx));
            if warn {
                executor.timer(Duration::from_secs(2)).await;
                cx.update(|cx| crate::screenshot_tool_window::demo_press(true, cx));
            }
            window.await;
        })
        .detach();
        return;
    }
    if mode != "1" {
        return;
    }
    fn settings(
        cx: &App,
    ) -> Option<gpui::WindowHandle<crate::settings_window::SettingsWindow>> {
        cx.global::<crate::app_windows::AppWindows>().settings
    }
    fn search(text: &'static str, cx: &mut App) {
        if let Some(window) = settings(cx) {
            window
                .update(cx, |view, _, cx| view.demo_search_shortcuts(text, cx))
                .ok();
        }
    }
    cx.spawn(async move |cx| {
        let executor = cx.background_executor().clone();
        let wait = |secs: f64| executor.timer(Duration::from_secs_f64(secs));
        wait(4.).await;
        tracing::info!("demo: menu");
        cx.update(|cx| crate::tray::demo_open_menu(7., cx));
        wait(8.5).await;
        tracing::info!("demo: shortcuts tab");
        cx.update(|cx| {
            crate::app_windows::open_settings(Page::Shortcuts, cx);
            cx.activate(true);
        });
        wait(5.).await;
        cx.update(|cx| search("area", cx));
        wait(5.).await;
        cx.update(|cx| search("", cx));
        wait(2.).await;
        tracing::info!("demo: system default flow");
        let flow = cx.update(|cx| run(true, cx));
        let presses = executor.clone();
        cx.spawn(async move |cx| {
            // Yes!, then Done while macOS still has the keys (the warning),
            // then Done again once the rig has turned them off.
            for (at, label) in [(3.5, "yes"), (4., "done"), (11., "done again")] {
                presses.timer(Duration::from_secs_f64(at)).await;
                tracing::info!(label, "demo: press");
                cx.update(|cx| crate::screenshot_tool_window::demo_press(true, cx));
            }
        })
        .detach();
        flow.await;
        tracing::info!("demo: flow finished");
        cx.update(|cx| {
            crate::app_windows::open_settings(Page::General, cx);
            crate::app_windows::open_settings(Page::Shortcuts, cx);
        });
        wait(5.).await;
        tracing::info!("demo: menu with the new shortcuts");
        cx.update(|cx| crate::tray::demo_open_menu(7., cx));
        wait(9.).await;
        tracing::info!("demo: done");
    })
    .detach();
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
    fn holding_the_system_keys_needs_both_of_them() {
        let mut bindings = Map::new();
        assert!(!holds_system_defaults(&bindings));
        assign(&mut bindings, ShotAction::Area, &shift_cmd("Digit4"));
        assert!(!holds_system_defaults(&bindings));
        assign(&mut bindings, ShotAction::Fullscreen, &shift_cmd("Digit3"));
        assert!(holds_system_defaults(&bindings));
        assign(&mut bindings, ShotAction::Window, &shift_cmd("Digit3"));
        assert!(!holds_system_defaults(&bindings));
    }

    #[test]
    fn giving_the_keys_back_clears_only_the_system_combos() {
        let mut bindings = Map::new();
        for (action, hotkey) in system_defaults() {
            assign(&mut bindings, action, &hotkey);
        }
        let (all_in_one, keys) = all_in_one_default();
        assign(&mut bindings, all_in_one, &keys);
        let other = combo("KeyW", true, true, true, false);
        assign(&mut bindings, ShotAction::Window, &other);
        assert!(holds_any_system_key(&bindings));
        assert!(release_system_keys(&mut bindings));
        assert!(!holds_any_system_key(&bindings));
        assert_eq!(bound(&bindings, "screenshotWindow"), Some(other));
        assert_eq!(bindings.len(), 1);
        assert!(!release_system_keys(&mut bindings));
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

    /// `defaults write` stores old-style plist values as strings.
    #[test]
    fn string_valued_prefs_read_like_typed_ones() {
        let prefs = json!({"AppleSymbolicHotKeys": {
            "28": {
                "enabled": "1",
                "value": {"parameters": ["51", "20", "1179648"], "type": "standard"}
            },
            "29": {"enabled": "0"},
            "30": {"enabled": "YES"},
            "31": {"enabled": "NO"},
            "184": {"enabled": "0"},
        }});
        assert_eq!(
            macos_owned_combos(&prefs),
            vec![shift_cmd("Digit3"), shift_cmd("Digit4")]
        );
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

    /// Yes! shows the steps while macOS has the keys, Done warns and stays,
    /// and either takes the keys once they are free.
    #[test]
    fn a_check_only_lets_free_keys_through() {
        assert_eq!(after_check(false, true), AfterCheck::TakeKeys);
        assert_eq!(after_check(true, true), AfterCheck::TakeKeys);
        assert_eq!(after_check(false, false), AfterCheck::ShowSteps);
        assert_eq!(after_check(true, false), AfterCheck::Warn);
    }

    #[test]
    fn the_keys_are_free_once_3_and_4_are() {
        assert!(!keys_free(&macos_owned_combos(&Value::Null)));
        assert!(keys_free(&[]));
        // ⌃⇧⌘4 (copy area) left on does not stand in Cap's way.
        assert!(keys_free(&[combo("Digit4", true, true, false, true)]));
        assert!(!keys_free(&[shift_cmd("Digit3")]));
    }

    #[test]
    fn reserved_combos_are_only_reserved_on_macos() {
        let cmd_tab = combo("Tab", true, false, false, false);
        assert_eq!(reserved_by_macos(&cmd_tab), cfg!(target_os = "macos"));
        assert!(!reserved_by_macos(&shift_cmd("Digit4")));
        assert!(!reserved_by_macos(&combo("KeyR", true, false, false, true)));
    }

    #[cfg(target_os = "macos")]
    fn parse_xml_plist_to_cf_table(xml: &str) -> Option<core_foundation::dictionary::CFDictionary> {
        use core_foundation::base::{CFType, TCFType as _};
        use core_foundation::data::CFData;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::propertylist::{create_with_data, kCFPropertyListImmutable};

        let data = CFData::from_buffer(xml.as_bytes());
        let (plist_ptr, _) = create_with_data(data, kCFPropertyListImmutable).unwrap();
        let root = unsafe { CFType::wrap_under_create_rule(plist_ptr) };
        let dict = root.downcast::<CFDictionary>()?;
        cf_dict_get(&dict, "AppleSymbolicHotKeys")?.downcast::<CFDictionary>()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cf_dict_parsing_matches_json_across_all_plist_value_shapes() {
        assert_eq!(
            macos_owned_combos_from_cf_dict(None),
            macos_owned_combos(&Value::Null)
        );

        let all_disabled_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>AppleSymbolicHotKeys</key><dict>
    <key>28</key><dict><key>enabled</key><false/></dict>
    <key>29</key><dict><key>enabled</key><integer>0</integer></dict>
    <key>30</key><dict><key>enabled</key><string>0</string></dict>
    <key>31</key><dict><key>enabled</key><string>NO</string></dict>
    <key>184</key><dict><key>enabled</key><string>false</string></dict>
  </dict>
</dict></plist>"#;
        let table = parse_xml_plist_to_cf_table(all_disabled_xml);
        assert!(macos_owned_combos_from_cf_dict(table.as_ref()).is_empty());

        let mixed_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>AppleSymbolicHotKeys</key><dict>
    <key>28</key><dict>
      <key>enabled</key><string>1</string>
      <key>value</key><dict>
        <key>parameters</key><array>
          <string>51</string><string>20</string><string>1179648</string>
        </array>
        <key>type</key><string>standard</string>
      </dict>
    </dict>
    <key>29</key><dict><key>enabled</key><string>0</string></dict>
    <key>30</key><dict>
      <key>enabled</key><true/>
      <key>value</key><dict>
        <key>parameters</key><array>
          <integer>115</integer><integer>1</integer><integer>1572864</integer>
        </array>
        <key>type</key><string>standard</string>
      </dict>
    </dict>
    <key>31</key><dict><key>enabled</key><integer>0</integer></dict>
    <key>184</key><dict><key>enabled</key><string> YES </string></dict>
  </dict>
</dict></plist>"#;
        let mixed_json = json!({"AppleSymbolicHotKeys": {
            "28": {
                "enabled": "1",
                "value": {"parameters": ["51", "20", "1179648"], "type": "standard"}
            },
            "29": {"enabled": "0"},
            "30": {
                "enabled": true,
                "value": {"parameters": [115, 1, 1572864], "type": "standard"}
            },
            "31": {"enabled": 0},
            "184": {"enabled": " YES "}
        }});
        let mixed_table = parse_xml_plist_to_cf_table(mixed_xml);
        assert_eq!(
            macos_owned_combos_from_cf_dict(mixed_table.as_ref()),
            macos_owned_combos(&mixed_json)
        );
        assert_eq!(
            macos_owned_combos_from_cf_dict(mixed_table.as_ref()),
            vec![
                shift_cmd("Digit3"),
                combo("KeyS", true, false, true, false),
                shift_cmd("Digit5"),
            ]
        );

        let fallback_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>AppleSymbolicHotKeys</key><dict>
    <key>28</key><string>not-a-dict</string>
    <key>29</key><dict><key>enabled</key><false/></dict>
    <key>30</key><dict>
      <key>value</key><dict>
        <key>parameters</key><array><integer>65535</integer><integer>65535</integer><integer>0</integer></array>
      </dict>
    </dict>
    <key>31</key><dict><key>enabled</key><false/></dict>
    <key>184</key><dict><key>enabled</key><false/></dict>
  </dict>
</dict></plist>"#;
        let fallback_table = parse_xml_plist_to_cf_table(fallback_xml);
        assert_eq!(
            macos_owned_combos_from_cf_dict(fallback_table.as_ref()),
            vec![shift_cmd("Digit3"), shift_cmd("Digit4")]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_cfpreferences_matches_defaults_export_and_plutil() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let legacy = {
            let exported = Command::new("/usr/bin/defaults")
                .args(["export", "com.apple.symbolichotkeys", "-"])
                .output();
            match exported {
                Ok(output) if output.status.success() => {
                    let json = Command::new("/usr/bin/plutil")
                        .args(["-convert", "json", "-o", "-", "-"])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                        .and_then(|mut child| {
                            if let Some(mut stdin) = child.stdin.take() {
                                stdin.write_all(&output.stdout)?;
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
                _ => macos_owned_combos(&Value::Null),
            }
        };
        assert_eq!(read_macos_owned(), legacy);
    }
}
