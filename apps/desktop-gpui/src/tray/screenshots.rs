//! The screenshot block of the menu bar menu, in the reference's layout: the
//! capture rows with Cap's Record Display / Window / Area closing that group,
//! then desktop icons, open and pin, then capture history. It replaces the
//! mode-dependent capture rows and "Take a Screenshot".

use gpui::App;

use super::{Entry, TrayItem, menu_icon};
use crate::main_window::{Mode, TargetType};
use crate::screenshot_entry::{self, MENU_CAPTURE, MENU_TOOLS, ShotAction};

#[derive(Clone, Debug, PartialEq)]
pub struct ShotMenu {
    pub visible: Vec<ShotAction>,
    /// The rows that do something in this build; the rest show greyed.
    pub available: Vec<ShotAction>,
    pub desktop_icons_hidden: bool,
}

impl ShotMenu {
    /// Every row listed and enabled except Previous Area, which waits for a
    /// first area capture.
    #[cfg(test)]
    pub fn everything() -> Self {
        let visible: Vec<_> = MENU_CAPTURE
            .iter()
            .chain(MENU_TOOLS.iter().flat_map(|group| group.iter()))
            .copied()
            .filter(|action| *action != ShotAction::PreviousArea && action.supported())
            .collect();
        Self {
            available: visible.clone(),
            visible,
            desktop_icons_hidden: false,
        }
    }
}

/// The raster Windows draws for a row; macOS draws [`symbol`].
fn icon(action: ShotAction) -> Option<&'static str> {
    match action {
        ShotAction::Area | ShotAction::AllInOne => Some("area"),
        ShotAction::PreviousArea => Some("previous-area"),
        ShotAction::Fullscreen => Some("display"),
        ShotAction::Window => Some("window"),
        ShotAction::SelfTimer | ShotAction::Scrolling | ShotAction::Text => Some("screenshot"),
        ShotAction::CaptureHistory => Some("previous"),
        _ => None,
    }
}

/// The SF Symbol for a row on macOS, or `None` where Cap draws its own glyph.
#[cfg(target_os = "macos")]
pub fn symbol(action: ShotAction, desktop_icons_hidden: bool) -> Option<&'static str> {
    Some(match action {
        ShotAction::AllInOne => "1.circle",
        ShotAction::Area
        | ShotAction::AreaCopy
        | ShotAction::AreaSave
        | ShotAction::AreaAnnotate
        | ShotAction::AreaPin => "viewfinder",
        ShotAction::PreviousArea => return None,
        ShotAction::Fullscreen => "display",
        ShotAction::Window => "macwindow",
        ShotAction::Scrolling => "arrow.down",
        ShotAction::SelfTimer => "timer",
        ShotAction::Text => "textformat",
        ShotAction::ToggleDesktopIcons if desktop_icons_hidden => "eye",
        ShotAction::ToggleDesktopIcons => "eye.slash",
        ShotAction::OpenFile | ShotAction::AnnotateLast => "pencil",
        ShotAction::OpenFromClipboard => "doc.on.clipboard",
        ShotAction::PinImage => "pin",
        ShotAction::CaptureHistory | ShotAction::RestoreLastCapture => {
            "clock.arrow.circlepath"
        }
        ShotAction::ToggleOverlays
        | ShotAction::SaveAllOverlays
        | ShotAction::CloseAllOverlays => "rectangle.stack",
    })
}

fn row(action: ShotAction, menu: &ShotMenu) -> Entry {
    Entry::Item {
        title: action.menu_title(menu.desktop_icons_hidden).into(),
        item: Some(TrayItem::Shot(action)),
        enabled: menu.available.contains(&action),
        icon: icon(action).and_then(menu_icon),
        accelerator: None,
    }
}

pub fn entries(menu: &ShotMenu) -> Vec<Entry> {
    let mut entries: Vec<Entry> = MENU_CAPTURE
        .iter()
        .filter(|action| menu.visible.contains(action))
        .map(|action| row(*action, menu))
        .collect();
    for group in MENU_TOOLS {
        let rows: Vec<_> = group
            .iter()
            .filter(|action| menu.visible.contains(action))
            .map(|action| row(*action, menu))
            .collect();
        if rows.is_empty() {
            continue;
        }
        if !entries.is_empty() {
            entries.push(Entry::Separator);
        }
        entries.extend(rows);
    }
    entries
}

fn is_mode_row(entry: &Entry) -> bool {
    matches!(
        entry,
        Entry::Item {
            item: Some(
                TrayItem::RecordDisplay
                    | TrayItem::RecordWindow
                    | TrayItem::RecordArea
                    | TrayItem::ScreenshotDisplay
                    | TrayItem::ScreenshotWindow
                    | TrayItem::ScreenshotArea
                    | TrayItem::TakeScreenshot
            ),
            ..
        }
    )
}

/// Put the block where the mode's capture rows were. Those rows (and "Take a
/// Screenshot", which Capture Fullscreen covers) leave; Record Display,
/// Window and Area close the block's capture group whatever the mode, where
/// the reference has its Record Screen row, so no action is listed twice.
pub fn insert(entries: &mut Vec<Entry>, block: Vec<Entry>) {
    if block.is_empty() {
        return;
    }
    let previous = crate::i18n::tr::tray::previous();
    let at = entries
        .iter()
        .position(is_mode_row)
        .or_else(|| {
            entries
                .iter()
                .position(|entry| matches!(entry, Entry::Submenu { title, .. } if title == previous))
        })
        .unwrap_or(entries.len());
    let had_mode_rows = entries.iter().any(is_mode_row);
    entries.retain(|entry| !is_mode_row(entry));

    let mut block = block;
    let captures_end = block
        .iter()
        .position(|entry| matches!(entry, Entry::Separator))
        .unwrap_or(block.len());
    let recording = [TargetType::Display, TargetType::Window, TargetType::Area]
        .map(|target| super::capture_entry(target, Mode::Studio));
    block.splice(captures_end..captures_end, recording);
    if !had_mode_rows {
        block.push(Entry::Separator);
    }
    entries.splice(at..at, block);
}

/// Whether the desktop icons were hidden when the menu was last built, for
/// the Show/Hide Desktop Icons row's glyph, which is drawn without `cx`.
static DESKTOP_ICONS_HIDDEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn desktop_icons_hidden() -> bool {
    DESKTOP_ICONS_HIDDEN.load(std::sync::atomic::Ordering::Acquire)
}

pub fn state(cx: &App) -> ShotMenu {
    let all = MENU_CAPTURE
        .iter()
        .chain(MENU_TOOLS.iter().flat_map(|group| group.iter()))
        .copied();
    ShotMenu {
        visible: all
            .clone()
            .filter(|action| screenshot_entry::visible(*action, cx))
            .collect(),
        available: all
            .filter(|action| screenshot_entry::available(*action, cx))
            .collect(),
        desktop_icons_hidden: {
            let hidden = screenshot_entry::active(ShotAction::ToggleDesktopIcons, cx);
            DESKTOP_ICONS_HIDDEN.store(hidden, std::sync::atomic::Ordering::Release);
            hidden
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main_window::Mode;

    fn titles(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Separator => "-".to_string(),
                Entry::Item { title, .. } | Entry::Submenu { title, .. } => title.clone(),
                Entry::SectionHeader { title } => title.clone(),
                Entry::ModePicker { .. } => "mode".to_string(),
            })
            .collect()
    }

    fn desktop_icons_row() -> &'static [&'static str] {
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            &["Hide Desktop Icons", "-"]
        } else {
            &[]
        }
    }

    #[test]
    fn the_block_follows_the_reference_order() {
        let mut expected = vec![
            "All-In-One",
            "Capture Area",
            "Capture Fullscreen",
            "Capture Window",
            "Scrolling Capture",
            "Self-Timer",
            "Capture Text (OCR)",
            "-",
        ];
        expected.extend(desktop_icons_row());
        expected.extend(["Open...", "Pin to the Screen...", "-", "Capture History..."]);
        assert_eq!(titles(&entries(&ShotMenu::everything())), expected);
    }

    #[test]
    fn previous_area_appears_under_capture_area_once_there_is_one() {
        let mut menu = ShotMenu::everything();
        menu.visible.insert(2, ShotAction::PreviousArea);
        menu.available.push(ShotAction::PreviousArea);
        let titles = titles(&entries(&menu));
        assert_eq!(
            &titles[..4],
            &[
                "All-In-One",
                "Capture Area",
                "Capture Previous Area",
                "Capture Fullscreen"
            ]
        );
    }

    #[test]
    fn rows_without_their_feature_are_greyed_in_place() {
        let mut menu = ShotMenu::everything();
        menu.available.retain(|action| *action != ShotAction::Scrolling);
        let rows = entries(&menu);
        let scrolling = rows
            .iter()
            .find(|entry| {
                matches!(entry, Entry::Item { item: Some(TrayItem::Shot(ShotAction::Scrolling)), .. })
            })
            .unwrap();
        assert!(matches!(scrolling, Entry::Item { enabled: false, .. }));
        assert_eq!(rows.len(), entries(&ShotMenu::everything()).len());
    }

    #[test]
    fn hidden_desktop_icons_read_show() {
        let mut menu = ShotMenu::everything();
        menu.desktop_icons_hidden = true;
        let titles = titles(&entries(&menu));
        assert_eq!(
            titles.iter().any(|title| title == "Show Desktop Icons"),
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
        assert!(!titles.iter().any(|title| title == "Hide Desktop Icons"));
    }

    fn mode_rows(entries: &[Entry]) -> Vec<TrayItem> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item {
                    item: Some(item), ..
                } if is_mode_row(entry) => Some(item.clone()),
                _ => None,
            })
            .collect()
    }

    /// The block replaces the mode's capture rows in every mode: Record
    /// Display / Window / Area close the capture group, nothing is listed
    /// twice, and the rows after it (Notes, Previous, Settings) stay.
    #[test]
    fn the_block_takes_the_place_of_the_mode_rows() {
        for mode in [Mode::Studio, Mode::Instant, Mode::Screenshot] {
            let mut menu = super::super::build_menu(mode, &[], "0.1.0");
            insert(&mut menu, entries(&ShotMenu::everything()));
            let titles = titles(&menu);
            let text = titles
                .iter()
                .position(|title| title == "Capture Text (OCR)")
                .unwrap();
            assert_eq!(
                &titles[text + 1..text + 5],
                &["Record Display", "Record Window", "Record Area", "-"],
                "{mode:?}"
            );
            assert_eq!(
                mode_rows(&menu),
                vec![
                    TrayItem::RecordDisplay,
                    TrayItem::RecordWindow,
                    TrayItem::RecordArea
                ],
                "{mode:?}"
            );
            assert!(!titles.iter().any(|title| title.starts_with("Screenshot ")));
            assert!(!titles.iter().any(|title| title == "Take a Screenshot"));
            let all_in_one = titles.iter().position(|title| title == "All-In-One").unwrap();
            assert_eq!(titles[all_in_one - 1], "-");
            let previous = titles.iter().position(|title| title == "Previous").unwrap();
            assert_eq!(titles[previous - 1], "-");
            assert_eq!(titles[previous - 2], "Capture History...");
            assert!(titles.iter().any(|title| title == "Settings..."));
        }
        let mut menu = super::super::build_menu(Mode::Studio, &[], "0.1.0");
        insert(&mut menu, entries(&ShotMenu::everything()));
        let mut meeting = menu.clone();
        super::super::meetings::insert(
            &mut meeting,
            vec![Entry::item("Start Notes", TrayItem::MeetingToggle)],
        );
        let with_notes = titles(&meeting);
        let notes = with_notes.iter().position(|title| title == "Start Notes").unwrap();
        let history = with_notes
            .iter()
            .position(|title| title == "Capture History...")
            .unwrap();
        assert!(history < notes);
    }

    #[test]
    fn every_row_carries_its_shortcut_slot() {
        for action in MENU_CAPTURE
            .iter()
            .chain(MENU_TOOLS.iter().flat_map(|group| group.iter()))
        {
            let hotkey = crate::hotkeys::HotkeyAction::for_shot(*action);
            assert_eq!(
                super::super::hotkey_action(&TrayItem::Shot(*action)),
                Some(hotkey)
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn every_row_symbol_exists_on_this_macos() {
        for action in crate::screenshot_entry::ALL {
            for hidden in [false, true] {
                let Some(symbol) = symbol(action, hidden) else {
                    assert!(icon(action).and_then(menu_icon).is_some(), "{action:?}");
                    continue;
                };
                assert!(
                    super::super::mac::row_image(symbol).is_some(),
                    "{symbol} has no image"
                );
            }
        }
    }
}
