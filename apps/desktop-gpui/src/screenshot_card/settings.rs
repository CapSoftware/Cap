//! What happens after a screenshot, and how its card behaves. Everything
//! lives in its own store section, `screenshot_after_capture`, so it never
//! collides with `general_settings` keys other features add.
//!
//! The older `postScreenshotBehaviour` key (Copy / Edit / Both / Save) is
//! read once, by [`migrate`], and carried over so an update changes nothing
//! for people who already picked one. Fresh installs get the card.

use serde_json::{Map, Value};

use crate::store::{self, PostScreenshotBehaviour};

pub const SECTION: &str = "screenshot_after_capture";
const LEGACY_KEY: &str = "postScreenshotBehaviour";

const SHOW_CARD: &str = "showCard";
const COPY: &str = "copy";
const SAVE: &str = "save";
const UPLOAD: &str = "upload";
const OPEN_EDITOR: &str = "openEditor";
const PIN: &str = "pin";
const POSITION: &str = "cardPosition";
const FOLLOW_ACTIVE_SCREEN: &str = "moveToActiveScreen";
const SIZE: &str = "cardSize";
const AUTO_CLOSE: &str = "autoClose";
const AUTO_CLOSE_ACTION: &str = "autoCloseAction";
const AUTO_CLOSE_SECONDS: &str = "autoCloseSeconds";
const CLOSE_AFTER_DRAG: &str = "closeAfterDragging";
const CLOSE_AFTER_UPLOAD: &str = "closeAfterUploading";
const SAVE_BUTTON: &str = "saveButton";
/// With Copy and Upload both on after a capture: what ends on the clipboard.
const CLIPBOARD_WHEN_BOTH: &str = "clipboardWhenCopyAndUpload";
/// Where Save used to write before the output settings owned it. Moved to
/// [`OUTPUT_EXPORT_PATH`] at launch and then removed.
const LEGACY_EXPORT_LOCATION: &str = "exportLocation";
/// The output settings' store section and its export folder: the one place
/// Save writes to. Absent means the Desktop.
const OUTPUT_SECTION: &str = "screenshot_output";
const OUTPUT_EXPORT_PATH: &str = "exportPath";
/// Close All Overlays' "Don't ask for confirmation".
const SKIP_CLOSE_ALL_CONFIRM: &str = "skipCloseAllConfirm";
/// The first-use tips already shown, by key.
const TIPS_SHOWN: &str = "tipsShown";
/// The tip that greets a first screenshot; existing installs never see it.
pub const FIRST_CAPTURE_TIP: &str = "firstCapture";

/// The card sizes, smallest first, as card widths in points, with the
/// matching heights in [`SIZE_HEIGHTS`]: 140 x 100 up to 350 x 250, about
/// 7:5 whatever the capture's shape. The middle step is 210 x 150.
pub const SIZE_STEPS: [f32; 5] = [140., 168., 210., 250., 350.];
pub const SIZE_HEIGHTS: [f32; 5] = [100., 120., 150., 180., 250.];
pub const DEFAULT_SIZE: usize = 2;
pub const CARD_ASPECT: f32 = 150. / 210.;

pub const AUTO_CLOSE_INTERVALS: [u32; 8] = [5, 10, 15, 30, 60, 120, 300, 600];
pub const DEFAULT_AUTO_CLOSE_SECONDS: u32 = 30;

/// Whether this platform can pin; its checkbox, button and menu item stay
/// hidden where it cannot.
pub fn pin_available() -> bool {
    crate::pinned_screenshots::available()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ShowCard,
    Copy,
    Save,
    Upload,
    OpenEditor,
    Pin,
}

impl Action {
    pub const ALL: [Self; 6] = [
        Self::ShowCard,
        Self::Copy,
        Self::Save,
        Self::Upload,
        Self::OpenEditor,
        Self::Pin,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::ShowCard => SHOW_CARD,
            Self::Copy => COPY,
            Self::Save => SAVE,
            Self::Upload => UPLOAD,
            Self::OpenEditor => OPEN_EDITOR,
            Self::Pin => PIN,
        }
    }

    pub fn available(self) -> bool {
        self != Self::Pin || pin_available()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AfterCapture {
    pub show_card: bool,
    pub copy: bool,
    pub save: bool,
    pub upload: bool,
    pub open_editor: bool,
    pub pin: bool,
}

impl AfterCapture {
    pub const NONE: Self = Self {
        show_card: false,
        copy: false,
        save: false,
        upload: false,
        open_editor: false,
        pin: false,
    };

    pub const NEW_INSTALL: Self = Self {
        show_card: true,
        ..Self::NONE
    };

    /// What an earlier version did for this person. An existing install with
    /// no choice saved opened the editor, the old default.
    pub fn from_legacy(legacy: Option<PostScreenshotBehaviour>) -> Self {
        match legacy.unwrap_or(PostScreenshotBehaviour::OpenEditor) {
            PostScreenshotBehaviour::OpenEditor => Self {
                open_editor: true,
                ..Self::NONE
            },
            PostScreenshotBehaviour::Copy => Self {
                copy: true,
                ..Self::NONE
            },
            PostScreenshotBehaviour::CopyAndOpenEditor => Self {
                copy: true,
                open_editor: true,
                ..Self::NONE
            },
            // Labelled "Do nothing": the capture only went to the library.
            // Writing a file somewhere new would be a surprise; the card is
            // the smallest visible change.
            PostScreenshotBehaviour::Save => Self::NEW_INSTALL,
        }
    }

    pub fn get(&self, action: Action) -> bool {
        match action {
            Action::ShowCard => self.show_card,
            Action::Copy => self.copy,
            Action::Save => self.save,
            Action::Upload => self.upload,
            Action::OpenEditor => self.open_editor,
            Action::Pin => self.pin,
        }
    }

    fn set(&mut self, action: Action, on: bool) {
        match action {
            Action::ShowCard => self.show_card = on,
            Action::Copy => self.copy = on,
            Action::Save => self.save = on,
            Action::Upload => self.upload = on,
            Action::OpenEditor => self.open_editor = on,
            Action::Pin => self.pin = on,
        }
    }

    /// Something happens after a capture. Pin does not count until it exists.
    pub fn any(&self) -> bool {
        Action::ALL
            .into_iter()
            .any(|action| action.available() && self.get(action))
    }

    /// The same choice with `action` switched, or `None` when that would
    /// leave nothing happening after a capture.
    pub fn with(self, action: Action, on: bool) -> Option<Self> {
        let mut next = self;
        next.set(action, on);
        next.any().then_some(next)
    }

    /// The closest of the four older choices, for the shortcut descriptions
    /// that still speak in those terms.
    pub fn legacy(&self) -> PostScreenshotBehaviour {
        match (self.copy, self.open_editor) {
            (true, true) => PostScreenshotBehaviour::CopyAndOpenEditor,
            (true, false) => PostScreenshotBehaviour::Copy,
            (false, true) => PostScreenshotBehaviour::OpenEditor,
            (false, false) => PostScreenshotBehaviour::Save,
        }
    }

    fn parse(section: &Map<String, Value>) -> Option<Self> {
        // The section is written whole by `migrate`, so a missing key means
        // the choice was never made.
        let mut after = Self::NONE;
        for action in Action::ALL {
            after.set(action, section.get(action.key())?.as_bool()?);
        }
        Some(after)
    }

    fn write(&self, section: &mut Map<String, Value>) {
        for action in Action::ALL {
            section.insert(action.key().into(), Value::Bool(self.get(action)));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCloseAction {
    SaveAndClose,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveButton {
    ExportLocation,
    Ask,
}

/// With Copy and Upload both on after a capture, both want the clipboard:
/// the upload's link replaces the copied image (what Cap has always done),
/// or the image stays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipboardWhenBoth {
    #[default]
    Link,
    Image,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardPrefs {
    pub side: Side,
    pub follow_active_screen: bool,
    /// Index into [`SIZE_STEPS`].
    pub size: usize,
    pub auto_close: bool,
    pub auto_close_action: AutoCloseAction,
    pub auto_close_secs: u32,
    pub close_after_drag: bool,
    pub close_after_upload: bool,
    pub save_button: SaveButton,
    pub clipboard_when_both: ClipboardWhenBoth,
}

impl Default for CardPrefs {
    fn default() -> Self {
        Self {
            side: Side::Left,
            follow_active_screen: true,
            size: DEFAULT_SIZE,
            auto_close: false,
            auto_close_action: AutoCloseAction::SaveAndClose,
            auto_close_secs: DEFAULT_AUTO_CLOSE_SECONDS,
            close_after_drag: true,
            close_after_upload: true,
            save_button: SaveButton::ExportLocation,
            clipboard_when_both: ClipboardWhenBoth::Link,
        }
    }
}

fn bool_at(map: &Map<String, Value>, key: &str, default: bool) -> bool {
    map.get(key).and_then(Value::as_bool).unwrap_or(default)
}

impl CardPrefs {
    fn parse(map: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        let size = map
            .get(SIZE)
            .and_then(Value::as_u64)
            .map(|size| (size as usize).min(SIZE_STEPS.len() - 1))
            .unwrap_or(defaults.size);
        let auto_close_secs = map
            .get(AUTO_CLOSE_SECONDS)
            .and_then(Value::as_u64)
            .and_then(|secs| u32::try_from(secs).ok())
            .filter(|secs| AUTO_CLOSE_INTERVALS.contains(secs))
            .unwrap_or(defaults.auto_close_secs);
        Self {
            side: match map.get(POSITION).and_then(Value::as_str) {
                Some("right") => Side::Right,
                _ => Side::Left,
            },
            follow_active_screen: bool_at(map, FOLLOW_ACTIVE_SCREEN, defaults.follow_active_screen),
            size,
            auto_close: bool_at(map, AUTO_CLOSE, defaults.auto_close),
            auto_close_action: match map.get(AUTO_CLOSE_ACTION).and_then(Value::as_str) {
                Some("close") => AutoCloseAction::Close,
                _ => AutoCloseAction::SaveAndClose,
            },
            auto_close_secs,
            close_after_drag: bool_at(map, CLOSE_AFTER_DRAG, defaults.close_after_drag),
            close_after_upload: bool_at(map, CLOSE_AFTER_UPLOAD, defaults.close_after_upload),
            save_button: match map.get(SAVE_BUTTON).and_then(Value::as_str) {
                Some("ask") => SaveButton::Ask,
                _ => SaveButton::ExportLocation,
            },
            clipboard_when_both: match map.get(CLIPBOARD_WHEN_BOTH).and_then(Value::as_str) {
                Some("image") => ClipboardWhenBoth::Image,
                _ => ClipboardWhenBoth::Link,
            },
        }
    }

    pub fn card_width(&self) -> f32 {
        SIZE_STEPS[self.size.min(SIZE_STEPS.len() - 1)]
    }

    pub fn card_height(&self) -> f32 {
        SIZE_HEIGHTS[self.size.min(SIZE_HEIGHTS.len() - 1)]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Side(Side),
    FollowActiveScreen(bool),
    Size(usize),
    AutoClose(bool),
    AutoCloseAction(AutoCloseAction),
    AutoCloseSeconds(u32),
    CloseAfterDrag(bool),
    CloseAfterUpload(bool),
    SaveButton(SaveButton),
    ClipboardWhenBoth(ClipboardWhenBoth),
}

impl Change {
    fn apply(&self, section: &mut Map<String, Value>) {
        let (key, value) = match self {
            Self::Side(side) => (
                POSITION,
                Value::from(match side {
                    Side::Left => "left",
                    Side::Right => "right",
                }),
            ),
            Self::FollowActiveScreen(on) => (FOLLOW_ACTIVE_SCREEN, Value::Bool(*on)),
            Self::Size(size) => (SIZE, Value::from((*size).min(SIZE_STEPS.len() - 1))),
            Self::AutoClose(on) => (AUTO_CLOSE, Value::Bool(*on)),
            Self::AutoCloseAction(action) => (
                AUTO_CLOSE_ACTION,
                Value::from(match action {
                    AutoCloseAction::SaveAndClose => "saveAndClose",
                    AutoCloseAction::Close => "close",
                }),
            ),
            Self::AutoCloseSeconds(secs) => (AUTO_CLOSE_SECONDS, Value::from(*secs)),
            Self::CloseAfterDrag(on) => (CLOSE_AFTER_DRAG, Value::Bool(*on)),
            Self::CloseAfterUpload(on) => (CLOSE_AFTER_UPLOAD, Value::Bool(*on)),
            Self::SaveButton(button) => (
                SAVE_BUTTON,
                Value::from(match button {
                    SaveButton::ExportLocation => "exportLocation",
                    SaveButton::Ask => "ask",
                }),
            ),
            Self::ClipboardWhenBoth(choice) => (
                CLIPBOARD_WHEN_BOTH,
                Value::from(match choice {
                    ClipboardWhenBoth::Link => "link",
                    ClipboardWhenBoth::Image => "image",
                }),
            ),
        };
        section.insert(key.into(), value);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub after: AfterCapture,
    pub card: CardPrefs,
}

impl Settings {
    /// From the section, falling back to what [`migrate`] would write when it
    /// has not run (a store edited by hand, a test).
    pub fn parse(
        section: &Map<String, Value>,
        legacy: Option<PostScreenshotBehaviour>,
        existing_install: bool,
    ) -> Self {
        Self {
            after: AfterCapture::parse(section)
                .unwrap_or_else(|| first_choice(legacy, existing_install)),
            card: CardPrefs::parse(section),
        }
    }

    pub fn load() -> Self {
        let general = store::store_section(store::GENERAL_SETTINGS);
        Self::parse(
            &store::store_section(SECTION),
            legacy_choice(&general),
            keeps_older_behaviour(&general),
        )
    }
}

/// The after-capture choice in `section`, if it has been written.
pub fn after_capture_in(section: &Map<String, Value>) -> Option<AfterCapture> {
    AfterCapture::parse(section)
}

fn first_choice(legacy: Option<PostScreenshotBehaviour>, existing_install: bool) -> AfterCapture {
    if existing_install {
        AfterCapture::from_legacy(legacy)
    } else {
        AfterCapture::NEW_INSTALL
    }
}

/// Whether this person used Cap before: the one shared test, which every
/// screenshot feature's migration uses.
fn existing_install(general: &Map<String, Value>) -> bool {
    store::is_existing_install(general)
}

/// Whether the first after-capture choice follows the older behaviour: an
/// existing install, or a stored "After a screenshot" value of any kind,
/// which an earlier version wrote even where a store reset or a skipped
/// onboarding left the flags unset.
fn keeps_older_behaviour(general: &Map<String, Value>) -> bool {
    existing_install(general) || general.contains_key(LEGACY_KEY)
}

fn legacy_choice(general: &Map<String, Value>) -> Option<PostScreenshotBehaviour> {
    use store::SettingsEnum as _;
    PostScreenshotBehaviour::from_json(general.get(LEGACY_KEY)?.as_str()?)
}

/// The section as `migrate` leaves it: the after-capture choice written
/// whole, decided from the older key once. Returns `None` when there is
/// nothing to change.
pub fn migrated_section(
    section: &Map<String, Value>,
    general: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    if AfterCapture::parse(section).is_some() {
        return None;
    }
    let mut next = section.clone();
    first_choice(legacy_choice(general), keeps_older_behaviour(general)).write(&mut next);
    if existing_install(general) && !next.contains_key(TIPS_SHOWN) {
        // "Your first screenshot" would not be true for them.
        next.insert(TIPS_SHOWN.into(), Value::from(vec![FIRST_CAPTURE_TIP]));
    }
    Some(next)
}

pub fn skip_close_all_confirm() -> bool {
    store::store_section(SECTION)
        .get(SKIP_CLOSE_ALL_CONFIRM)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn set_skip_close_all_confirm(skip: bool) -> bool {
    store::update_store_section(SECTION, |section| {
        section.insert(SKIP_CLOSE_ALL_CONFIRM.into(), Value::from(skip));
        true
    })
}

/// The tips already shown, from `section`.
pub fn tips_shown_in(section: &Map<String, Value>) -> Vec<String> {
    section
        .get(TIPS_SHOWN)
        .and_then(Value::as_array)
        .map(|keys| keys.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn tips_shown() -> Vec<String> {
    tips_shown_in(&store::store_section(SECTION))
}

/// Remembers that a tip was shown, so it never shows again.
pub fn mark_tip_shown(key: &str) -> bool {
    store::update_store_section(SECTION, |section| {
        let mut shown = tips_shown_in(section);
        if shown.iter().any(|existing| existing == key) {
            return false;
        }
        shown.push(key.to_string());
        section.insert(TIPS_SHOWN.into(), Value::from(shown));
        true
    })
}

/// Run at launch, before anything on a fresh install completes startup.
pub fn migrate() {
    migrate_export_location();
    let general = store::store_section(store::GENERAL_SETTINGS);
    let written = store::update_store_section(SECTION, |section| {
        match migrated_section(section, &general) {
            Some(next) => {
                *section = next;
                true
            }
            None => false,
        }
    });
    if written {
        tracing::info!(
            existing = existing_install(&general),
            legacy = ?legacy_choice(&general),
            "screenshot after-capture settings migrated"
        );
    }
}

/// Writes the after-capture choice. Refuses one that leaves nothing on.
pub fn set_after_capture(after: AfterCapture) -> bool {
    if !after.any() {
        return false;
    }
    store::update_store_section(SECTION, |section| {
        after.write(section);
        true
    })
}

pub fn apply(change: Change) -> bool {
    store::update_store_section(SECTION, |section| {
        change.apply(section);
        true
    })
}

/// The folder Save writes to.
/// Hands a folder the card kept for itself to the output settings (unless
/// they already name one) and drops the card's copy. Whether either changed.
fn move_export_location(card: &mut Map<String, Value>, output: &mut Map<String, Value>) -> bool {
    let Some(legacy) = card.remove(LEGACY_EXPORT_LOCATION) else {
        return false;
    };
    let folder = legacy.as_str().map(str::trim).filter(|path| !path.is_empty());
    let output_has_one = output
        .get(OUTPUT_EXPORT_PATH)
        .and_then(Value::as_str)
        .is_some_and(|path| !path.trim().is_empty());
    if let Some(folder) = folder
        && !output_has_one
    {
        output.insert(OUTPUT_EXPORT_PATH.into(), Value::from(folder));
    }
    true
}

/// Moves a custom card folder into the output settings. The output section
/// is written first, so a crash in between never loses the folder.
fn migrate_export_location() {
    let mut card = store::store_section(SECTION);
    let mut output = store::store_section(OUTPUT_SECTION);
    if !move_export_location(&mut card, &mut output) {
        return;
    }
    if let Some(folder) = output.get(OUTPUT_EXPORT_PATH).cloned() {
        store::update_store_section(OUTPUT_SECTION, |section| {
            if section.contains_key(OUTPUT_EXPORT_PATH) {
                return false;
            }
            section.insert(OUTPUT_EXPORT_PATH.into(), folder);
            true
        });
    }
    store::update_store_section(SECTION, |section| section.remove(LEGACY_EXPORT_LOCATION).is_some());
    tracing::info!("screenshot card export folder moved to the output settings");
}

/// The folder Save writes to: the output settings' export folder, or the
/// Desktop.
pub fn export_dir() -> std::path::PathBuf {
    crate::screenshot_output::OutputSettings::load().export_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh, onboarded, started but not onboarded: the shared
    /// existing-install test decides the first after-capture choice.
    #[test]
    fn after_capture_migration_follows_the_shared_install_test() {
        for (name, general, existing) in store::install_profiles() {
            let section = migrated_section(&Map::new(), &general).expect("written");
            let after = Settings::parse(&section, None, false).after;
            let expected = if existing {
                AfterCapture::from_legacy(None)
            } else {
                AfterCapture::NEW_INSTALL
            };
            assert_eq!(after, expected, "{name}");
        }
    }
    use crate::store::SettingsEnum as _;
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_fresh_install_gets_the_card_and_nothing_else() {
        let section = migrated_section(&Map::new(), &Map::new()).expect("written");
        let settings = Settings::parse(&section, None, false);
        assert_eq!(settings.after, AfterCapture::NEW_INSTALL);
        assert!(settings.after.show_card);
        assert!(!settings.after.copy && !settings.after.save && !settings.after.open_editor);
    }

    #[test]
    fn every_older_choice_carries_over_and_do_nothing_gets_the_card() {
        for (stored, card, copy, open_editor) in [
            ("copy", false, true, false),
            ("openEditor", false, false, true),
            ("copyAndOpenEditor", false, true, true),
            // "Do nothing" never wrote a file anywhere, so it gets the card
            // rather than a Save that would start dropping PNGs on the Desktop.
            ("save", true, false, false),
        ] {
            let general = map(json!({ "postScreenshotBehaviour": stored, "theme": "system" }));
            let section = migrated_section(&Map::new(), &general).expect("written");
            let after = Settings::parse(&section, None, false).after;
            assert_eq!(
                (after.show_card, after.copy, after.open_editor),
                (card, copy, open_editor),
                "{stored}"
            );
            assert!(!after.save && !after.upload && !after.pin, "{stored}");
        }
    }

    #[test]
    fn an_existing_install_that_never_chose_keeps_opening_the_editor() {
        let general = map(json!({ "hasCompletedStartup": true, "theme": "dark" }));
        let section = migrated_section(&Map::new(), &general).expect("written");
        let after = Settings::parse(&section, None, false).after;
        assert_eq!(
            after,
            AfterCapture {
                open_editor: true,
                ..AfterCapture::NONE
            }
        );
    }

    #[test]
    fn existing_installs_skip_the_first_screenshot_tip_and_new_ones_get_it() {
        let existing = map(json!({ "hasCompletedStartup": true }));
        let section = migrated_section(&Map::new(), &existing).expect("written");
        assert_eq!(tips_shown_in(&section), [FIRST_CAPTURE_TIP]);
        let section = migrated_section(&Map::new(), &Map::new()).expect("written");
        assert!(tips_shown_in(&section).is_empty());
    }

    #[test]
    fn either_completion_flag_makes_an_install_existing() {
        for flag in ["hasCompletedStartup", "hasCompletedOnboarding"] {
            for value in [true, false] {
                let mut general = Map::new();
                general.insert(flag.into(), Value::from(value));
                assert_eq!(existing_install(&general), value, "{flag}");
            }
        }
    }

    #[test]
    fn a_stored_older_choice_is_kept_without_the_flags() {
        let general = map(json!({ "postScreenshotBehaviour": "copy" }));
        assert!(!existing_install(&general));
        let section = migrated_section(&Map::new(), &general).expect("written");
        let after = Settings::parse(&section, None, false).after;
        assert!(after.copy && !after.show_card, "{after:?}");
    }

    #[test]
    fn other_general_settings_alone_are_a_new_install() {
        for general in [
            Map::new(),
            map(json!({ "theme": "dark" })),
            map(json!({ "hasCompletedStartup": false, "hasCompletedOnboarding": false })),
        ] {
            assert!(!existing_install(&general), "{general:?}");
            let section = migrated_section(&Map::new(), &general).expect("written");
            assert_eq!(Settings::parse(&section, None, false).after, AfterCapture::NEW_INSTALL);
        }
    }

    #[test]
    fn an_existing_install_with_no_stored_choice_keeps_what_it_had() {
        // 0.6.3 and earlier: no `postScreenshotBehaviour` key read as the
        // enum's default, `OpenEditor` (`store.rs`, `default = OpenEditor`),
        // so those people saw the editor after every screenshot.
        assert_eq!(PostScreenshotBehaviour::default(), PostScreenshotBehaviour::OpenEditor);
        assert_eq!(
            AfterCapture::from_legacy(None),
            AfterCapture::from_legacy(Some(PostScreenshotBehaviour::default()))
        );
        for flag in ["hasCompletedStartup", "hasCompletedOnboarding"] {
            let mut general = Map::new();
            general.insert(flag.into(), Value::from(true));
            assert_eq!(legacy_choice(&general), None);
            let section = migrated_section(&Map::new(), &general).expect("written");
            assert_eq!(
                Settings::parse(&section, None, false).after,
                AfterCapture {
                    open_editor: true,
                    ..AfterCapture::NONE
                },
                "{flag}"
            );
        }
    }

    #[test]
    fn an_unknown_older_value_reads_as_the_old_default() {
        let general = map(json!({ "postScreenshotBehaviour": "somethingNewer" }));
        let section = migrated_section(&Map::new(), &general).expect("written");
        assert!(Settings::parse(&section, None, false).after.open_editor);
    }

    #[test]
    fn migration_runs_once_and_never_overrides_a_later_choice() {
        let general = map(json!({ "postScreenshotBehaviour": "copy" }));
        let first = migrated_section(&Map::new(), &general).expect("written");
        assert_eq!(migrated_section(&first, &general), None);
        let mut changed = first.clone();
        AfterCapture::NEW_INSTALL.write(&mut changed);
        assert_eq!(migrated_section(&changed, &general), None);
        assert_eq!(
            Settings::parse(&changed, Some(PostScreenshotBehaviour::Copy), true).after,
            AfterCapture::NEW_INSTALL
        );
    }

    #[test]
    fn migration_keeps_card_preferences_already_in_the_section() {
        let section = map(json!({ "cardPosition": "right" }));
        let next = migrated_section(&section, &Map::new()).expect("written");
        assert_eq!(CardPrefs::parse(&next).side, Side::Right);
    }

    #[test]
    fn reading_before_migration_matches_what_migration_writes() {
        for general in [
            Map::new(),
            map(json!({ "theme": "dark" })),
            map(json!({ "hasCompletedOnboarding": true })),
            map(json!({ "postScreenshotBehaviour": "copyAndOpenEditor" })),
        ] {
            let migrated = migrated_section(&Map::new(), &general).expect("written");
            let existing = keeps_older_behaviour(&general);
            assert_eq!(
                Settings::parse(&Map::new(), legacy_choice(&general), existing),
                Settings::parse(&migrated, None, false)
            );
        }
    }

    #[test]
    fn at_least_one_action_stays_on() {
        let only_card = AfterCapture::NEW_INSTALL;
        assert_eq!(only_card.with(Action::ShowCard, false), None);
        let both = only_card.with(Action::Copy, true).expect("allowed");
        assert_eq!(
            both.with(Action::ShowCard, false),
            Some(AfterCapture {
                copy: true,
                ..AfterCapture::NONE
            })
        );
        assert!(!set_after_capture(AfterCapture::NONE));
    }

    #[test]
    fn pin_alone_does_not_count_until_it_exists() {
        let pin_only = AfterCapture {
            pin: true,
            ..AfterCapture::NONE
        };
        assert_eq!(pin_only.any(), pin_available());
    }

    #[test]
    fn card_defaults() {
        let prefs = CardPrefs::parse(&Map::new());
        assert_eq!(prefs, CardPrefs::default());
        assert_eq!(prefs.side, Side::Left);
        assert!(prefs.follow_active_screen);
        assert_eq!(prefs.size, 2);
        assert_eq!((prefs.card_width(), prefs.card_height()), (210., 150.));
        let sizes: Vec<(f32, f32)> = (0..SIZE_STEPS.len())
            .map(|size| {
                let prefs = CardPrefs { size, ..CardPrefs::default() };
                (prefs.card_width(), prefs.card_height())
            })
            .collect();
        assert_eq!(
            sizes,
            [(140., 100.), (168., 120.), (210., 150.), (250., 180.), (350., 250.)]
        );
        assert!(!prefs.auto_close);
        assert_eq!(prefs.auto_close_action, AutoCloseAction::SaveAndClose);
        assert_eq!(prefs.auto_close_secs, 30);
        assert!(prefs.close_after_drag);
        assert!(prefs.close_after_upload);
        assert_eq!(prefs.save_button, SaveButton::ExportLocation);
        // Nothing stored: the link wins, as it always has.
        assert_eq!(prefs.clipboard_when_both, ClipboardWhenBoth::Link);
    }

    #[test]
    fn a_custom_card_folder_moves_to_the_output_settings() {
        let mut card = map(json!({"showCard": true, "exportLocation": "/Users/me/Shots"}));
        let mut output = Map::new();
        assert!(move_export_location(&mut card, &mut output));
        assert_eq!(output.get("exportPath"), Some(&json!("/Users/me/Shots")));
        assert!(!card.contains_key("exportLocation"));
        assert_eq!(card.get("showCard"), Some(&json!(true)));
        // Nothing left to move the next time.
        assert!(!move_export_location(&mut card, &mut output));
    }

    #[test]
    fn the_output_settings_folder_wins_and_blanks_are_dropped() {
        let mut card = map(json!({"exportLocation": "/Users/me/Old"}));
        let mut output = map(json!({"exportPath": "/Users/me/New"}));
        assert!(move_export_location(&mut card, &mut output));
        assert_eq!(output.get("exportPath"), Some(&json!("/Users/me/New")));
        assert!(!card.contains_key("exportLocation"));

        let mut card = map(json!({"exportLocation": "  "}));
        let mut output = Map::new();
        assert!(move_export_location(&mut card, &mut output));
        assert!(!output.contains_key("exportPath"));
        assert!(!card.contains_key("exportLocation"));
    }

    #[test]
    fn card_preferences_round_trip_and_reject_garbage() {
        let mut section = Map::new();
        for change in [
            Change::Side(Side::Right),
            Change::FollowActiveScreen(false),
            Change::Size(4),
            Change::AutoClose(true),
            Change::AutoCloseAction(AutoCloseAction::Close),
            Change::AutoCloseSeconds(600),
            Change::CloseAfterDrag(false),
            Change::CloseAfterUpload(false),
            Change::SaveButton(SaveButton::Ask),
            Change::ClipboardWhenBoth(ClipboardWhenBoth::Image),
        ] {
            change.apply(&mut section);
        }
        let prefs = CardPrefs::parse(&section);
        assert_eq!(prefs.side, Side::Right);
        assert!(!prefs.follow_active_screen);
        assert_eq!(prefs.size, 4);
        assert!(prefs.auto_close);
        assert_eq!(prefs.auto_close_action, AutoCloseAction::Close);
        assert_eq!(prefs.auto_close_secs, 600);
        assert!(!prefs.close_after_drag && !prefs.close_after_upload);
        assert_eq!(prefs.save_button, SaveButton::Ask);
        assert_eq!(prefs.clipboard_when_both, ClipboardWhenBoth::Image);

        let garbage = map(json!({ "cardSize": 99, "autoCloseSeconds": 7, "cardPosition": 3 }));
        let prefs = CardPrefs::parse(&garbage);
        assert_eq!(prefs.size, SIZE_STEPS.len() - 1);
        assert_eq!(prefs.auto_close_secs, DEFAULT_AUTO_CLOSE_SECONDS);
        assert_eq!(prefs.side, Side::Left);
    }

    #[test]
    fn a_half_written_choice_reads_as_unmade() {
        let section = map(json!({ "showCard": true, "copy": false }));
        assert_eq!(AfterCapture::parse(&section), None);
        assert!(migrated_section(&section, &Map::new()).is_some());
    }

    #[test]
    fn the_store_round_trips_through_the_real_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("store");
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "general_settings": { "postScreenshotBehaviour": "copyAndOpenEditor" },
                "auth": { "token": "kept" }
            }))
            .unwrap(),
        )
        .unwrap();
        store::set_test_tauri_store_path(Some(path.clone()));
        migrate();
        let after = Settings::load().after;
        assert!(after.copy && after.open_editor && !after.show_card);
        assert_eq!(
            store::GeneralSettings::load().post_screenshot_behaviour,
            PostScreenshotBehaviour::CopyAndOpenEditor
        );
        assert!(set_after_capture(AfterCapture::NEW_INSTALL));
        assert_eq!(
            store::GeneralSettings::load().post_screenshot_behaviour,
            PostScreenshotBehaviour::Save,
            "the older field follows the new choice"
        );
        migrate();
        assert_eq!(Settings::load().after, AfterCapture::NEW_INSTALL);
        assert!(apply(Change::Size(0)));
        assert_eq!(Settings::load().card.size, 0);
        let raw: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["auth"]["token"], "kept");
        assert_eq!(
            raw["general_settings"]["postScreenshotBehaviour"],
            "copyAndOpenEditor"
        );
        store::set_test_tauri_store_path(None);
    }
}
