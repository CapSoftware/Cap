//! The screenshot entry points the menu bar menu, the global shortcuts and
//! Settings › Shortcuts share: one action per slot, in menu order.
//!
//! Area, Fullscreen and Window run here today. Every other action runs the
//! hook its feature registers with [`register`] at startup; until one does,
//! the menu shows the row disabled and the shortcut does nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{App, Global};

use crate::{app_windows, i18n::tr, main_window::TargetType};

/// One screenshot slot. The store keys are stable: the first three are the
/// shortcuts Cap already had, so existing bindings keep working.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShotAction {
    AllInOne,
    Area,
    PreviousArea,
    Fullscreen,
    Window,
    Scrolling,
    SelfTimer,
    Text,
    AreaCopy,
    AreaSave,
    AreaAnnotate,
    AreaPin,
    ToggleDesktopIcons,
    OpenFile,
    OpenFromClipboard,
    AnnotateLast,
    PinImage,
    CaptureHistory,
    RestoreLastCapture,
    ToggleOverlays,
    SaveAllOverlays,
    CloseAllOverlays,
}

pub const ALL: [ShotAction; 22] = [
    ShotAction::AllInOne,
    ShotAction::Area,
    ShotAction::PreviousArea,
    ShotAction::Fullscreen,
    ShotAction::Window,
    ShotAction::Scrolling,
    ShotAction::SelfTimer,
    ShotAction::Text,
    ShotAction::AreaCopy,
    ShotAction::AreaSave,
    ShotAction::AreaAnnotate,
    ShotAction::AreaPin,
    ShotAction::ToggleDesktopIcons,
    ShotAction::OpenFile,
    ShotAction::OpenFromClipboard,
    ShotAction::AnnotateLast,
    ShotAction::PinImage,
    ShotAction::CaptureHistory,
    ShotAction::RestoreLastCapture,
    ShotAction::ToggleOverlays,
    ShotAction::SaveAllOverlays,
    ShotAction::CloseAllOverlays,
];

pub struct SettingsGroup {
    pub title: fn() -> &'static str,
    /// The Settings card's element id.
    pub id: &'static str,
    pub cards: &'static [&'static [ShotAction]],
}

/// The groups in the order the reference lists them. Screenshots sits in
/// Cap's own Screenshots section, which also carries the after-capture
/// choice; the rest are their own sections.
pub const SETTINGS_GENERAL: SettingsGroup = SettingsGroup {
    title: tr::shot_entry::sections::general,
    id: "shortcuts-general",
    cards: &[&[
        ShotAction::AllInOne,
        ShotAction::ToggleDesktopIcons,
        ShotAction::CaptureHistory,
        ShotAction::RestoreLastCapture,
    ]],
};

pub const SETTINGS_SCREENSHOTS: &[&[ShotAction]] = &[
    &[
        ShotAction::Area,
        ShotAction::PreviousArea,
        ShotAction::Fullscreen,
        ShotAction::Window,
        ShotAction::SelfTimer,
    ],
    &[
        ShotAction::AreaCopy,
        ShotAction::AreaSave,
        ShotAction::AreaAnnotate,
        ShotAction::AreaPin,
    ],
];

pub const SETTINGS_AFTER_RECORDING: [SettingsGroup; 5] = [
    SettingsGroup {
        title: tr::shot_entry::sections::scrolling,
        id: "shortcuts-scrolling",
        cards: &[&[ShotAction::Scrolling]],
    },
    SettingsGroup {
        title: tr::shot_entry::sections::ocr,
        id: "shortcuts-ocr",
        cards: &[&[ShotAction::Text]],
    },
    SettingsGroup {
        title: crate::screenshot_card::OverlayAction::group_title,
        id: "shortcuts-quick-access",
        cards: &[&[
            ShotAction::ToggleOverlays,
            ShotAction::SaveAllOverlays,
            ShotAction::CloseAllOverlays,
        ]],
    },
    SettingsGroup {
        title: tr::shot_entry::sections::pin,
        id: "shortcuts-pin",
        cards: &[&[ShotAction::PinImage]],
    },
    SettingsGroup {
        title: tr::shot_entry::sections::annotate,
        id: "shortcuts-annotate",
        cards: &[&[
            ShotAction::OpenFile,
            ShotAction::OpenFromClipboard,
            ShotAction::AnnotateLast,
        ]],
    },
];

/// KEY-005: the editor's tool keys follow this group on the Shortcuts tab.
pub const TOOL_KEYS_AFTER: &str = "shortcuts-annotate";

/// The menu bar menu's Screenshot section, under Quick Capture.
pub const MENU_SCREENSHOT: [ShotAction; 5] = [
    ShotAction::Area,
    ShotAction::Window,
    ShotAction::Fullscreen,
    ShotAction::Scrolling,
    ShotAction::Text,
];

/// The Screenshot section's More submenu, in groups. Pin an Image… sits
/// with the other pin rows instead.
pub const MENU_MORE: [&[ShotAction]; 2] = [
    &[
        ShotAction::SelfTimer,
        ShotAction::PreviousArea,
        ShotAction::OpenFile,
    ],
    &[ShotAction::ToggleDesktopIcons],
];

/// Every screenshot row the menu bar menu has.
pub const MENU_ALL: [ShotAction; 12] = [
    ShotAction::AllInOne,
    ShotAction::Area,
    ShotAction::Window,
    ShotAction::Fullscreen,
    ShotAction::Scrolling,
    ShotAction::Text,
    ShotAction::SelfTimer,
    ShotAction::PreviousArea,
    ShotAction::PinImage,
    ShotAction::OpenFile,
    ShotAction::ToggleDesktopIcons,
    ShotAction::CaptureHistory,
];

/// What a "Screenshot an area and …" shortcut does with its one capture,
/// whatever the after-capture setting says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterCapture {
    Copy,
    Save,
    Annotate,
    Pin,
    /// Never uploads by itself, whatever the after-capture settings say.
    Link(Option<LinkStep>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStep {
    Copy,
    Save,
    Annotate,
    Pin,
}

impl LinkStep {
    fn shortcut(self) -> AfterCapture {
        match self {
            Self::Copy => AfterCapture::Copy,
            Self::Save => AfterCapture::Save,
            Self::Annotate => AfterCapture::Annotate,
            Self::Pin => AfterCapture::Pin,
        }
    }
}

impl AfterCapture {
    /// The plain Screenshot area shortcut follows the After capture settings;
    /// these slots do only their own action. Pin runs through the pin hook in
    /// [`after_capture_extras`]. A plain link capture follows the settings
    /// without their upload.
    pub fn card_actions(
        self,
        settings: crate::screenshot_card::settings::AfterCapture,
    ) -> crate::screenshot_card::settings::AfterCapture {
        use crate::screenshot_card::settings::AfterCapture as Card;
        match self {
            Self::Copy => Card {
                copy: true,
                ..Card::NONE
            },
            Self::Save => Card {
                save: true,
                ..Card::NONE
            },
            Self::Annotate => Card {
                open_editor: true,
                ..Card::NONE
            },
            Self::Pin => Card::NONE,
            Self::Link(Some(step)) => step.shortcut().card_actions(settings),
            Self::Link(None) => Card {
                upload: false,
                ..settings
            },
        }
    }

    fn pins(self) -> bool {
        matches!(self, Self::Pin | Self::Link(Some(LinkStep::Pin)))
    }

    /// The after-capture setting this capture behaves as. Pin saves, then
    /// hands the image to the pin hook.
    pub fn behaviour(self) -> crate::store::PostScreenshotBehaviour {
        use crate::store::PostScreenshotBehaviour as Behaviour;
        match self {
            Self::Copy => Behaviour::Copy,
            Self::Save | Self::Pin => Behaviour::Save,
            Self::Annotate => Behaviour::OpenEditor,
            Self::Link(Some(step)) => step.shortcut().behaviour(),
            Self::Link(None) => Behaviour::default(),
        }
    }
}

impl ShotAction {
    pub fn store_key(self) -> &'static str {
        match self {
            Self::AllInOne => "screenshotAllInOne",
            Self::Area => "screenshotArea",
            Self::PreviousArea => "screenshotPreviousArea",
            Self::Fullscreen => "screenshotDisplay",
            Self::Window => "screenshotWindow",
            Self::Scrolling => "screenshotScrolling",
            Self::SelfTimer => "screenshotSelfTimer",
            Self::Text => "screenshotText",
            Self::AreaCopy => "screenshotAreaCopy",
            Self::AreaSave => "screenshotAreaSave",
            Self::AreaAnnotate => "screenshotAreaAnnotate",
            Self::AreaPin => "screenshotAreaPin",
            Self::ToggleDesktopIcons => "toggleDesktopIcons",
            Self::OpenFile => "screenshotOpenFile",
            Self::OpenFromClipboard => "screenshotOpenFromClipboard",
            Self::AnnotateLast => "screenshotAnnotateLast",
            Self::PinImage => "screenshotPinImage",
            Self::CaptureHistory => "openCaptureHistory",
            Self::RestoreLastCapture => "restoreLastCapture",
            Self::ToggleOverlays | Self::SaveAllOverlays | Self::CloseAllOverlays => {
                self.overlay_action().map_or("", |action| action.store_key())
            }
        }
    }

    /// The card's own action behind a Quick Access Overlay slot.
    pub fn overlay_action(self) -> Option<crate::screenshot_card::OverlayAction> {
        use crate::screenshot_card::OverlayAction;
        match self {
            Self::ToggleOverlays => Some(OverlayAction::Toggle),
            Self::SaveAllOverlays => Some(OverlayAction::SaveAll),
            Self::CloseAllOverlays => Some(OverlayAction::CloseAll),
            _ => None,
        }
    }

    pub fn from_store_key(key: &str) -> Option<Self> {
        ALL.into_iter().find(|action| action.store_key() == key)
    }

    /// The slots Cap had before this list: their shortcuts dispatch through
    /// their own `HotkeyAction` variants.
    pub fn is_legacy(self) -> bool {
        matches!(self, Self::Area | Self::Fullscreen | Self::Window)
    }

    pub fn after_capture(self) -> Option<AfterCapture> {
        match self {
            Self::AreaCopy => Some(AfterCapture::Copy),
            Self::AreaSave => Some(AfterCapture::Save),
            Self::AreaAnnotate => Some(AfterCapture::Annotate),
            Self::AreaPin => Some(AfterCapture::Pin),
            _ => None,
        }
    }

    pub fn menu_title(self, desktop_icons_hidden: bool) -> &'static str {
        match self {
            Self::AllInOne => tr::shot_entry::menu::all_in_one(),
            Self::Area => tr::shot_entry::menu::capture_area(),
            Self::PreviousArea => tr::shot_entry::menu::capture_previous_area(),
            Self::Fullscreen => tr::shot_entry::menu::capture_fullscreen(),
            Self::Window => tr::shot_entry::menu::capture_window(),
            Self::Scrolling => tr::shot_entry::menu::scrolling_capture(),
            Self::SelfTimer => tr::shot_entry::menu::self_timer(),
            Self::Text => tr::shot_entry::menu::capture_text(),
            Self::ToggleDesktopIcons if desktop_icons_hidden => {
                tr::shot_entry::menu::show_desktop_icons()
            }
            Self::ToggleDesktopIcons => tr::shot_entry::menu::hide_desktop_icons(),
            Self::OpenFile => tr::shot_entry::menu::open(),
            Self::PinImage => tr::shot_entry::menu::pin_to_screen(),
            Self::CaptureHistory => tr::shot_entry::menu::capture_history(),
            Self::AreaCopy
            | Self::AreaSave
            | Self::AreaAnnotate
            | Self::AreaPin
            | Self::OpenFromClipboard
            | Self::AnnotateLast
            | Self::RestoreLastCapture => self.settings_label(),
            Self::ToggleOverlays | Self::SaveAllOverlays | Self::CloseAllOverlays => {
                self.overlay_action().map_or("", |action| action.menu_label())
            }
        }
    }

    pub fn settings_label(self) -> &'static str {
        match self {
            Self::Area => tr::settings::shortcuts::label::screenshot_area(),
            Self::Fullscreen => tr::settings::shortcuts::label::screenshot_display(),
            Self::Window => tr::settings::shortcuts::label::screenshot_window(),
            Self::AllInOne => tr::shot_entry::label::all_in_one(),
            Self::PreviousArea => tr::shot_entry::label::previous_area(),
            Self::Scrolling => tr::shot_entry::label::scrolling(),
            Self::SelfTimer => tr::shot_entry::label::self_timer(),
            Self::Text => tr::shot_entry::label::copy_text(),
            Self::AreaCopy => tr::shot_entry::label::area_copy(),
            Self::AreaSave => tr::shot_entry::label::area_save(),
            Self::AreaAnnotate => tr::shot_entry::label::area_annotate(),
            Self::AreaPin => tr::shot_entry::label::area_pin(),
            Self::ToggleDesktopIcons => tr::shot_entry::label::desktop_icons(),
            Self::OpenFile => tr::shot_entry::label::open_file(),
            Self::OpenFromClipboard => tr::shot_entry::label::open_clipboard(),
            Self::AnnotateLast => tr::shot_entry::label::annotate_last(),
            Self::PinImage => tr::shot_entry::label::pin_image(),
            Self::CaptureHistory => tr::shot_entry::label::history(),
            Self::RestoreLastCapture => tr::shot_entry::label::restore_last(),
            Self::ToggleOverlays | Self::SaveAllOverlays | Self::CloseAllOverlays => {
                self.overlay_action().map_or("", |action| action.settings_label())
            }
        }
    }

    /// `(phrase, sentence)` for the new slots; the older three describe
    /// themselves through the after-capture setting in Settings.
    pub fn effect(self) -> Option<(fn() -> &'static str, fn() -> &'static str)> {
        Some(match self {
            Self::Area | Self::Fullscreen | Self::Window => return None,
            Self::AllInOne => (
                tr::shot_entry::effect::all_in_one,
                tr::shot_entry::sentence::all_in_one,
            ),
            Self::PreviousArea => (
                tr::shot_entry::effect::previous_area,
                tr::shot_entry::sentence::previous_area,
            ),
            Self::Scrolling => (
                tr::shot_entry::effect::scrolling,
                tr::shot_entry::sentence::scrolling,
            ),
            Self::SelfTimer => (
                tr::shot_entry::effect::self_timer,
                tr::shot_entry::sentence::self_timer,
            ),
            Self::Text => (
                tr::shot_entry::effect::copy_text,
                tr::shot_entry::sentence::copy_text,
            ),
            Self::AreaCopy => (
                tr::shot_entry::effect::area_copy,
                tr::shot_entry::sentence::area_copy,
            ),
            Self::AreaSave => (
                tr::shot_entry::effect::area_save,
                tr::shot_entry::sentence::area_save,
            ),
            Self::AreaAnnotate => (
                tr::shot_entry::effect::area_annotate,
                tr::shot_entry::sentence::area_annotate,
            ),
            Self::AreaPin => (
                tr::shot_entry::effect::area_pin,
                tr::shot_entry::sentence::area_pin,
            ),
            Self::ToggleDesktopIcons => (
                tr::shot_entry::effect::desktop_icons,
                tr::shot_entry::sentence::desktop_icons,
            ),
            Self::OpenFile => (
                tr::shot_entry::effect::open_file,
                tr::shot_entry::sentence::open_file,
            ),
            Self::OpenFromClipboard => (
                tr::shot_entry::effect::open_clipboard,
                tr::shot_entry::sentence::open_clipboard,
            ),
            Self::AnnotateLast => (
                tr::shot_entry::effect::annotate_last,
                tr::shot_entry::sentence::annotate_last,
            ),
            Self::PinImage => (
                tr::shot_entry::effect::pin_image,
                tr::shot_entry::sentence::pin_image,
            ),
            Self::CaptureHistory => (
                tr::shot_entry::effect::history,
                tr::shot_entry::sentence::history,
            ),
            Self::RestoreLastCapture => (
                tr::shot_entry::effect::restore_last,
                tr::shot_entry::sentence::restore_last,
            ),
            Self::ToggleOverlays | Self::SaveAllOverlays | Self::CloseAllOverlays => {
                return self.overlay_action().map(|action| action.effect());
            }
        })
    }

    fn built_in(self) -> bool {
        matches!(
            self,
            Self::AllInOne
                | Self::Area
                | Self::Fullscreen
                | Self::Window
                | Self::AreaCopy
                | Self::AreaSave
                | Self::AreaAnnotate
        )
    }

    /// Slots that make no sense where the platform cannot do them: Wayland
    /// has no desktop icons to hide and Linux no menu bar to list them.
    pub fn supported(self) -> bool {
        match self {
            Self::ToggleDesktopIcons => cfg!(any(target_os = "macos", target_os = "windows")),
            _ => true,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Hook {
    pub run: fn(&mut App),
    /// Whether the menu shows the row right now. Previous Area answers
    /// "has there been an area capture yet".
    pub visible: fn(&App) -> bool,
    /// For a toggle row, whether it is on: desktop icons hidden.
    pub active: fn(&App) -> bool,
}

// The feature modules register their hooks as they merge.
#[allow(dead_code)]
impl Hook {
    pub fn new(run: fn(&mut App)) -> Self {
        Self {
            run,
            visible: |_| true,
            active: |_| false,
        }
    }
}

#[derive(Default)]
struct Hooks {
    actions: HashMap<ShotAction, Hook>,
    pin_capture: Option<fn(PathBuf, &mut App)>,
}

impl Global for Hooks {}

/// A feature's startup call: `screenshot_entry::register(ShotAction::Text,
/// Hook::new(text_capture::start), cx)`.
#[allow(dead_code)]
pub fn register(action: ShotAction, hook: Hook, cx: &mut App) {
    cx.default_global::<Hooks>().actions.insert(action, hook);
    crate::tray::refresh_menu(cx);
}

/// The pin feature's entry for "Capture Area & Pin": pin this finished
/// screenshot.
#[allow(dead_code)]
pub fn register_pin_capture(pin: fn(PathBuf, &mut App), cx: &mut App) {
    cx.default_global::<Hooks>().pin_capture = Some(pin);
    crate::tray::refresh_menu(cx);
}

fn hook(action: ShotAction, cx: &App) -> Option<Hook> {
    cx.try_global::<Hooks>()?.actions.get(&action).copied()
}

fn pin_capture(cx: &App) -> Option<fn(PathBuf, &mut App)> {
    cx.try_global::<Hooks>()?.pin_capture
}

pub fn available(action: ShotAction, cx: &App) -> bool {
    if !action.supported() {
        return false;
    }
    if hook(action, cx).is_some() {
        return true;
    }
    match action {
        ShotAction::AreaPin => pin_capture(cx).is_some(),
        _ => action.built_in(),
    }
}

pub fn visible(action: ShotAction, cx: &App) -> bool {
    match action {
        ShotAction::PreviousArea => hook(action, cx).is_some_and(|hook| (hook.visible)(cx)),
        _ => action.supported() && hook(action, cx).is_none_or(|hook| (hook.visible)(cx)),
    }
}

pub fn active(action: ShotAction, cx: &App) -> bool {
    hook(action, cx).is_some_and(|hook| (hook.active)(cx))
}

pub fn run(action: ShotAction, cx: &mut App) {
    set_armed(None);
    run_unarmed(action, cx);
}

/// A bare link that captures with no picker (Display, Previous Area) follows
/// the link rules: no upload by itself, and the notice. Previous Area with no
/// area yet opens the area picker instead, which keeps the choice.
pub fn run_from_link(action: ShotAction, cx: &mut App) {
    let opens_picker = action == ShotAction::PreviousArea && !visible(action, cx);
    run_for_link(None, opens_picker, |cx| run_unarmed(action, cx), cx);
}

fn run_unarmed(action: ShotAction, cx: &mut App) {
    tracing::info!(?action, "screenshot entry");
    if let Some(hook) = hook(action, cx) {
        (hook.run)(cx);
        return;
    }
    match action {
        // The all-in-one picker replaces this when it lands; until then the
        // area picker is the closest thing.
        ShotAction::AllInOne | ShotAction::Area => {
            app_windows::arm_screenshot_picker(TargetType::Area, cx)
        }
        ShotAction::Window => app_windows::arm_screenshot_picker(TargetType::Window, cx),
        ShotAction::Fullscreen => {
            let display = scap_targets::Display::get_containing_cursor()
                .unwrap_or_else(scap_targets::Display::primary);
            crate::screenshot::take_screenshot(
                ScreenCaptureTarget::Display { id: display.id() },
                cx,
            );
        }
        ShotAction::AreaCopy | ShotAction::AreaSave | ShotAction::AreaAnnotate
        | ShotAction::AreaPin => {
            if action == ShotAction::AreaPin && pin_capture(cx).is_none() {
                tracing::warn!("pinning is not in this build");
                return;
            }
            app_windows::arm_screenshot_picker(TargetType::Area, cx);
            set_armed(action.after_capture());
        }
        _ => tracing::warn!(?action, "screenshot action not in this build"),
    }
}

/// The choice a "Capture Area & ..." shortcut armed for the picker it
/// opened. The capture that starts takes it and carries it to its own
/// finish, so a second capture can never take or clear another's choice;
/// closing the picker without a capture drops it. The generation moves on
/// every arm and every close, so a late reply can tell its picker is gone.
static ARMED: Mutex<(Option<AfterCapture>, u64)> = Mutex::new((None, 0));

fn set_armed(after: Option<AfterCapture>) {
    if let Ok(mut slot) = ARMED.lock() {
        *slot = (after, slot.1.wrapping_add(1));
    }
}

/// This capture's choice, if one was armed, and the picker it belongs to.
pub fn take_armed() -> (Option<AfterCapture>, u64) {
    ARMED
        .lock()
        .map(|mut slot| (slot.0.take(), slot.1))
        .unwrap_or((None, 0))
}

/// A capture that could not start (a refused permission, with the picker
/// still up) gives its choice back for the retry, unless that picker has
/// since closed or another shortcut armed a new one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn rearm(after: Option<AfterCapture>, generation: u64) {
    if let Ok(mut slot) = ARMED.lock()
        && slot.1 == generation
        && slot.0.is_none()
    {
        slot.0 = after;
    }
}

pub fn picker_closed() {
    set_armed(None);
}

/// Opening a picker closes any picker already up and drops its armed
/// choice, so a picker is armed after it opens. A capture with no picker
/// takes the choice as it starts, so it is armed before and cleared after.
pub fn run_for_link(
    step: Option<LinkStep>,
    opens_picker: bool,
    start: impl FnOnce(&mut App),
    cx: &mut App,
) {
    set_armed(None);
    if step == Some(LinkStep::Pin) && pin_capture(cx).is_none() {
        tracing::warn!("pinning is not in this build");
        return;
    }
    if opens_picker {
        start(cx);
        set_armed(Some(AfterCapture::Link(step)));
    } else {
        set_armed(Some(AfterCapture::Link(step)));
        start(cx);
        set_armed(None);
    }
}

pub fn after_capture_extras(after: AfterCapture, png: &Path, cx: &mut App) {
    if let AfterCapture::Link(_) = after {
        crate::text_capture::show_link_notice(crate::text_capture::LinkNotice::Screenshot, cx);
    }
    if after.pins()
        && let Some(pin) = pin_capture(cx)
    {
        pin(png.to_path_buf(), cx);
    }
}

/// Shortcut keys the features stored before they shared these slots. A
/// binding moves to its slot once, unless the slot already has one.
const RENAMED_KEYS: [(&str, ShotAction); 4] = [
    ("captureText", ShotAction::Text),
    ("pinImage", ShotAction::PinImage),
    ("scrollingCapture", ShotAction::Scrolling),
    ("allInOne", ShotAction::AllInOne),
];

fn migrate_renamed_keys(map: &mut serde_json::Map<String, serde_json::Value>) -> bool {
    let mut changed = false;
    for (old, action) in RENAMED_KEYS {
        if let Some(value) = map.remove(old) {
            changed = true;
            map.entry(action.store_key().to_string()).or_insert(value);
        }
    }
    changed
}

/// Run before the shortcuts register.
pub fn migrate_stored_shortcuts() {
    let mut map = crate::store::hotkeys_raw();
    if migrate_renamed_keys(&mut map) {
        crate::store::set_hotkeys_raw(&map);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_shortcut_keys_move_to_their_slots_once() {
        let mut map = serde_json::json!({
            "captureText": { "code": "KeyT" },
            "allInOne": { "code": "KeyA" },
            "screenshotAllInOne": { "code": "Digit5" },
            "screenshotArea": { "code": "Digit4" },
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(migrate_renamed_keys(&mut map));
        assert_eq!(map["screenshotText"]["code"], "KeyT");
        assert_eq!(map["screenshotAllInOne"]["code"], "Digit5");
        assert_eq!(map["screenshotArea"]["code"], "Digit4");
        assert!(!map.contains_key("captureText") && !map.contains_key("allInOne"));
        assert!(!migrate_renamed_keys(&mut map));
    }

    #[test]
    fn a_capture_area_shortcut_does_only_its_own_action() {
        use crate::screenshot_card::settings::AfterCapture as Card;
        let settings = Card {
            show_card: true,
            copy: false,
            save: true,
            upload: true,
            open_editor: false,
            pin: true,
        };
        let only = |copy, save, open_editor| Card {
            copy,
            save,
            open_editor,
            ..Card::NONE
        };
        assert_eq!(
            AfterCapture::Copy.card_actions(settings),
            only(true, false, false)
        );
        assert_eq!(
            AfterCapture::Save.card_actions(settings),
            only(false, true, false)
        );
        assert_eq!(
            AfterCapture::Annotate.card_actions(settings),
            only(false, false, true)
        );
        assert_eq!(
            AfterCapture::Pin.card_actions(settings),
            Card::NONE,
            "pinned once, by the pin hook, with nothing else"
        );
    }

    #[test]
    fn a_link_capture_never_uploads_by_itself() {
        use crate::screenshot_card::settings::AfterCapture as Card;
        let settings = Card {
            show_card: true,
            copy: false,
            save: false,
            upload: true,
            open_editor: false,
            pin: false,
        };
        let plain = AfterCapture::Link(None).card_actions(settings);
        assert_eq!(
            plain,
            Card {
                upload: false,
                ..settings
            }
        );
        for step in [
            LinkStep::Copy,
            LinkStep::Save,
            LinkStep::Annotate,
            LinkStep::Pin,
        ] {
            let after = AfterCapture::Link(Some(step)).card_actions(settings);
            assert_eq!(after, step.shortcut().card_actions(settings), "{step:?}");
            assert!(!after.upload, "{step:?}");
        }
        assert!(AfterCapture::Link(Some(LinkStep::Pin)).pins());
        assert!(AfterCapture::Pin.pins());
        assert!(!AfterCapture::Link(None).pins());
    }

    #[test]
    fn store_keys_are_unique_and_round_trip() {
        for action in ALL {
            assert_eq!(ShotAction::from_store_key(action.store_key()), Some(action));
            assert_eq!(
                ALL.iter()
                    .filter(|other| other.store_key() == action.store_key())
                    .count(),
                1
            );
        }
        assert_eq!(ShotAction::from_store_key("startRecording"), None);
    }

    /// The first three slots keep the keys existing users have bindings on.
    #[test]
    fn existing_bindings_keep_their_slots() {
        assert_eq!(ShotAction::Area.store_key(), "screenshotArea");
        assert_eq!(ShotAction::Fullscreen.store_key(), "screenshotDisplay");
        assert_eq!(ShotAction::Window.store_key(), "screenshotWindow");
        assert!(ALL.iter().filter(|action| action.is_legacy()).count() == 3);
    }

    #[test]
    fn menu_titles_use_caps_own_words() {
        let titles: Vec<_> = MENU_ALL
            .iter()
            .map(|action| action.menu_title(false))
            .collect();
        assert_eq!(
            titles,
            [
                "Quick Capture",
                "Screenshot area",
                "Screenshot window",
                "Screenshot display",
                "Scrolling screenshot",
                "Copy text from screen",
                "Screenshot with timer",
                "Same area again",
                "Pin an image\u{2026}",
                "Edit an image\u{2026}",
                "Hide desktop icons",
                "Recent captures\u{2026}",
            ]
        );
        assert_eq!(
            ShotAction::ToggleDesktopIcons.menu_title(true),
            "Show desktop icons"
        );
        let more: Vec<_> = MENU_MORE.iter().flat_map(|group| group.iter()).collect();
        for action in MENU_SCREENSHOT.iter().chain(more) {
            assert!(MENU_ALL.contains(action), "{action:?}");
        }
    }

    #[test]
    fn every_slot_has_a_label_and_the_new_ones_an_effect() {
        for action in ALL {
            assert!(!action.settings_label().is_empty());
            assert_eq!(action.effect().is_none(), action.is_legacy(), "{action:?}");
            if let Some((phrase, sentence)) = action.effect() {
                let phrase = phrase();
                let mut chars = phrase.chars();
                let first = chars.next().unwrap();
                assert_eq!(
                    sentence(),
                    format!("{}{}.", first.to_uppercase(), chars.as_str())
                );
            }
        }
    }

    /// KEY-005: after Screen Recording the Shortcuts tab lists Scrolling
    /// Capture, OCR, Quick Access Overlay, Pin, Annotate and the editor's
    /// tool keys, each in its own card, so no group can be left out of the
    /// page.
    #[test]
    fn every_shortcuts_group_has_its_own_card_in_reference_order() {
        let mut titles: Vec<&str> = Vec::new();
        for group in &SETTINGS_AFTER_RECORDING {
            titles.push((group.title)());
            if group.id == TOOL_KEYS_AFTER {
                titles.push(tr::screenshot_tools::keys::title());
            }
        }
        assert_eq!(
            titles,
            [
                tr::shot_entry::sections::scrolling(),
                tr::shot_entry::sections::ocr(),
                crate::screenshot_card::OverlayAction::group_title(),
                tr::shot_entry::sections::pin(),
                tr::shot_entry::sections::annotate(),
                tr::screenshot_tools::keys::title(),
            ]
        );
        let mut ids: Vec<&str> = std::iter::once(SETTINGS_GENERAL.id)
            .chain(SETTINGS_AFTER_RECORDING.iter().map(|group| group.id))
            .collect();
        assert!(ids.iter().all(|id| !id.is_empty()));
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "every group has its own card id");
        let annotate = SETTINGS_AFTER_RECORDING.last().unwrap();
        for action in [
            ShotAction::OpenFile,
            ShotAction::OpenFromClipboard,
            ShotAction::AnnotateLast,
        ] {
            assert!(annotate.cards[0].contains(&action), "{action:?}");
        }
    }

    /// Settings › Shortcuts names the card slots in sentence case; the menus
    /// use the card's own menu names.
    #[test]
    fn overlay_slots_are_sentence_case_in_settings_and_title_case_in_menus() {
        let actions = [
            ShotAction::ToggleOverlays,
            ShotAction::SaveAllOverlays,
            ShotAction::CloseAllOverlays,
        ];
        assert_eq!(
            actions.map(ShotAction::settings_label),
            ["Show or hide cards", "Save all cards", "Close all cards"]
        );
        assert_eq!(
            actions.map(|action| action.menu_title(false)),
            ["Show or hide cards", "Save all cards", "Close all cards"]
        );
    }

    /// Every slot sits in exactly one Settings card, and the Screenshots
    /// cards read like the reference.
    #[test]
    fn every_slot_has_one_settings_card() {
        let seen: Vec<ShotAction> = SETTINGS_GENERAL
            .cards
            .iter()
            .chain(SETTINGS_SCREENSHOTS.iter())
            .chain(
                SETTINGS_AFTER_RECORDING
                    .iter()
                    .flat_map(|group| group.cards.iter()),
            )
            .flat_map(|card| card.iter().copied())
            .collect();
        for action in ALL {
            assert_eq!(
                seen.iter().filter(|other| **other == action).count(),
                1,
                "{action:?}"
            );
        }
        assert_eq!(seen.len(), ALL.len());
        let labels: Vec<_> = SETTINGS_SCREENSHOTS
            .iter()
            .map(|card| {
                card.iter()
                    .map(|action| action.settings_label())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            labels,
            [
                vec![
                    "Screenshot area",
                    "Same area again",
                    "Screenshot display",
                    "Screenshot window",
                    "Screenshot with timer",
                ],
                vec![
                    "Screenshot an area to the clipboard",
                    "Screenshot an area and save it",
                    "Screenshot an area and edit it",
                    "Screenshot an area and pin it",
                ],
            ]
        );
    }

    /// One test owns the shared slot, so these steps cannot interleave with
    /// another test's.
    #[gpui::test]
    fn an_armed_choice_goes_to_one_capture_only(cx: &mut gpui::TestAppContext) {
        set_armed(Some(AfterCapture::Copy));
        picker_closed();
        assert_eq!(take_armed().0, None, "a cancelled picker leaves nothing");

        set_armed(Some(AfterCapture::Save));
        let (first, _) = take_armed();
        assert_eq!(first, Some(AfterCapture::Save));
        assert_eq!(take_armed().0, None, "a second capture gets no choice");
        picker_closed();
        assert_eq!(first, Some(AfterCapture::Save), "the first keeps its own");

        set_armed(Some(AfterCapture::Annotate));
        let (refused, generation) = take_armed();
        rearm(refused, generation);
        assert_eq!(
            take_armed().0,
            Some(AfterCapture::Annotate),
            "a retry gets it back"
        );

        set_armed(Some(AfterCapture::Copy));
        let (late, generation) = take_armed();
        picker_closed();
        rearm(late, generation);
        assert_eq!(take_armed().0, None, "a late reply after a close restores nothing");

        set_armed(Some(AfterCapture::Copy));
        let (late, generation) = take_armed();
        set_armed(Some(AfterCapture::Save));
        rearm(late, generation);
        assert_eq!(
            take_armed().0,
            Some(AfterCapture::Save),
            "a late reply never replaces a newer choice"
        );

        cx.update(|cx| run_from_link(ShotAction::PreviousArea, cx));
        assert_eq!(
            take_armed().0,
            Some(AfterCapture::Link(None)),
            "with no area yet, the picker it opens keeps the link's choice"
        );
        cx.update(|cx| {
            register(
                ShotAction::PreviousArea,
                Hook {
                    visible: |_| true,
                    ..Hook::new(|_| {})
                },
                cx,
            )
        });
        cx.update(|cx| run_from_link(ShotAction::PreviousArea, cx));
        assert_eq!(
            take_armed().0,
            None,
            "a capture that never took the choice leaves nothing for a later one"
        );
        set_armed(Some(AfterCapture::Copy));
        cx.update(|cx| run(ShotAction::PreviousArea, cx));
        assert_eq!(
            take_armed().0,
            None,
            "a shortcut or menu entry arms nothing"
        );
    }

    #[test]
    fn choices_map_to_the_after_capture_setting() {
        use crate::store::PostScreenshotBehaviour as Behaviour;
        assert_eq!(AfterCapture::Copy.behaviour(), Behaviour::Copy);
        assert_eq!(AfterCapture::Save.behaviour(), Behaviour::Save);
        assert_eq!(AfterCapture::Annotate.behaviour(), Behaviour::OpenEditor);
        assert_eq!(AfterCapture::Pin.behaviour(), Behaviour::Save);
        assert!(!AfterCapture::Copy.behaviour().opens_editor());
        assert!(AfterCapture::Copy.behaviour().copies());
    }
}
