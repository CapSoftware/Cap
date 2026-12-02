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
    PinImage,
    CaptureHistory,
    RestoreLastCapture,
}

/// Every slot.
pub const ALL: [ShotAction; 17] = [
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
    ShotAction::PinImage,
    ShotAction::CaptureHistory,
    ShotAction::RestoreLastCapture,
];

/// A Settings › Shortcuts group: its title and its cards of slots.
pub struct SettingsGroup {
    pub title: fn() -> &'static str,
    pub cards: &'static [&'static [ShotAction]],
}

/// The groups in the order the reference lists them. Screenshots sits in
/// Cap's own Screenshots section, which also carries the after-capture
/// choice; the rest are their own sections.
pub const SETTINGS_GENERAL: SettingsGroup = SettingsGroup {
    title: tr::shot_entry::sections::general,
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

pub const SETTINGS_AFTER_RECORDING: [SettingsGroup; 4] = [
    SettingsGroup {
        title: tr::shot_entry::sections::scrolling,
        cards: &[&[ShotAction::Scrolling]],
    },
    SettingsGroup {
        title: tr::shot_entry::sections::ocr,
        cards: &[&[ShotAction::Text]],
    },
    SettingsGroup {
        title: tr::shot_entry::sections::pin,
        cards: &[&[ShotAction::PinImage]],
    },
    SettingsGroup {
        title: tr::shot_entry::sections::annotate,
        cards: &[&[ShotAction::OpenFile]],
    },
];

/// The menu's capture rows, in order. Previous Area only shows once there is
/// a previous area.
pub const MENU_CAPTURE: [ShotAction; 8] = [
    ShotAction::AllInOne,
    ShotAction::Area,
    ShotAction::PreviousArea,
    ShotAction::Fullscreen,
    ShotAction::Window,
    ShotAction::Scrolling,
    ShotAction::SelfTimer,
    ShotAction::Text,
];

/// The menu's tool rows, each group after a separator.
pub const MENU_TOOLS: [&[ShotAction]; 3] = [
    &[ShotAction::ToggleDesktopIcons],
    &[ShotAction::OpenFile, ShotAction::PinImage],
    &[ShotAction::CaptureHistory],
];

/// What a "Capture Area & …" shortcut does with its one capture, whatever
/// the after-capture setting says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterCapture {
    Copy,
    Save,
    Annotate,
    Pin,
}

impl AfterCapture {
    /// The after-capture setting this capture behaves as. Pin saves, then
    /// hands the image to the pin hook.
    pub fn behaviour(self) -> crate::store::PostScreenshotBehaviour {
        use crate::store::PostScreenshotBehaviour as Behaviour;
        match self {
            Self::Copy => Behaviour::Copy,
            Self::Save | Self::Pin => Behaviour::Save,
            Self::Annotate => Behaviour::OpenEditor,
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
            Self::PinImage => "screenshotPinImage",
            Self::CaptureHistory => "openCaptureHistory",
            Self::RestoreLastCapture => "restoreLastCapture",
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

    /// The menu row's title.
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
            | Self::RestoreLastCapture => self.settings_label(),
        }
    }

    /// The Settings › Shortcuts row label.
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
            Self::PinImage => tr::shot_entry::label::pin_image(),
            Self::CaptureHistory => tr::shot_entry::label::history(),
            Self::RestoreLastCapture => tr::shot_entry::label::restore_last(),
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
        })
    }

    /// Whether Cap runs this action itself, without a feature's hook.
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

/// What a feature hands over for its action.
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

/// Whether pressing the slot does something in this build.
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

/// Whether the menu lists the slot now.
pub fn visible(action: ShotAction, cx: &App) -> bool {
    match action {
        ShotAction::PreviousArea => hook(action, cx).is_some_and(|hook| (hook.visible)(cx)),
        _ => action.supported() && hook(action, cx).is_none_or(|hook| (hook.visible)(cx)),
    }
}

pub fn active(action: ShotAction, cx: &App) -> bool {
    hook(action, cx).is_some_and(|hook| (hook.active)(cx))
}

/// Run a slot from the menu or its shortcut.
pub fn run(action: ShotAction, cx: &mut App) {
    tracing::info!(?action, "screenshot entry");
    PENDING.lock().map(|mut slot| slot.clear()).ok();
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
            if let (Some(after), Ok(mut slot)) = (action.after_capture(), PENDING.lock()) {
                slot.arm(after);
            }
        }
        _ => tracing::warn!(?action, "screenshot action not in this build"),
    }
}

/// The one capture a "Capture Area & …" shortcut armed. It is armed while
/// the picker is up, latched when the capture starts, and taken when the
/// capture finishes, so cancelling the picker leaves the next capture alone.
#[derive(Debug, Default, PartialEq, Eq)]
struct Pending {
    armed: Option<AfterCapture>,
    latched: Option<AfterCapture>,
}

impl Pending {
    fn arm(&mut self, after: AfterCapture) {
        self.armed = Some(after);
        self.latched = None;
    }

    fn capture_started(&mut self) {
        self.latched = self.armed.take();
    }

    fn picker_closed(&mut self) {
        self.armed = None;
    }

    fn take(&mut self) -> Option<AfterCapture> {
        self.latched.take()
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

static PENDING: Mutex<Pending> = Mutex::new(Pending {
    armed: None,
    latched: None,
});

/// `take_screenshot` calls this as a capture begins.
pub fn capture_started() {
    if let Ok(mut slot) = PENDING.lock() {
        slot.capture_started();
    }
}

/// The picker closed. A capture already started keeps its choice.
pub fn picker_closed() {
    if let Ok(mut slot) = PENDING.lock() {
        slot.picker_closed();
    }
}

/// `screenshot_finished` takes the finished capture's choice, if any.
pub fn take_after_capture() -> Option<AfterCapture> {
    PENDING.lock().ok().and_then(|mut slot| slot.take())
}

/// What a choice does beyond the after-capture behaviour it maps to.
pub fn after_capture_extras(after: AfterCapture, png: &Path, cx: &mut App) {
    if after == AfterCapture::Pin
        && let Some(pin) = pin_capture(cx)
    {
        pin(png.to_path_buf(), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_menu_lists_captures_in_reference_order() {
        let titles: Vec<_> = MENU_CAPTURE
            .iter()
            .map(|action| action.menu_title(false))
            .collect();
        assert_eq!(
            titles,
            [
                "All-In-One",
                "Capture Area",
                "Capture Previous Area",
                "Capture Fullscreen",
                "Capture Window",
                "Scrolling Capture",
                "Self-Timer",
                "Capture Text (OCR)",
            ]
        );
        let tools: Vec<Vec<_>> = MENU_TOOLS
            .iter()
            .map(|group| group.iter().map(|action| action.menu_title(false)).collect())
            .collect();
        assert_eq!(
            tools,
            [
                vec!["Hide Desktop Icons"],
                vec!["Open...", "Pin to the Screen..."],
                vec!["Capture History..."],
            ]
        );
        assert_eq!(
            ShotAction::ToggleDesktopIcons.menu_title(true),
            "Show Desktop Icons"
        );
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
                    "Capture Area",
                    "Capture Previous Area",
                    "Capture Fullscreen",
                    "Capture Window",
                    "Self-Timer",
                ],
                vec![
                    "Capture Area & Copy to Clipboard",
                    "Capture Area & Save",
                    "Capture Area & Annotate",
                    "Capture Area & Pin to the Screen",
                ],
            ]
        );
    }

    #[test]
    fn a_cancelled_picker_leaves_the_next_capture_alone() {
        let mut pending = Pending::default();
        pending.arm(AfterCapture::Copy);
        pending.picker_closed();
        pending.capture_started();
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn a_started_capture_keeps_its_choice_when_the_picker_closes() {
        let mut pending = Pending::default();
        pending.arm(AfterCapture::Save);
        pending.capture_started();
        pending.picker_closed();
        assert_eq!(pending.take(), Some(AfterCapture::Save));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn a_capture_without_a_choice_takes_nothing() {
        let mut pending = Pending::default();
        pending.capture_started();
        assert_eq!(pending.take(), None);
        pending.arm(AfterCapture::Annotate);
        pending.clear();
        pending.capture_started();
        assert_eq!(pending.take(), None);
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
