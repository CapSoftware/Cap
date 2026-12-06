//! The capture block of the menu bar menu: Quick Capture, a Screenshot
//! section (rarer actions under More), a Record section with the same three
//! targets, Pins, and Recent with the newest captures as thumbnails. It
//! replaces the mode-dependent capture rows and "Take a Screenshot".

use std::path::Path;

use gpui::{App, Global};

use super::{Entry, TrayItem, menu_icon};
use crate::capture_history::{self, HistoryItem, Kind};
use crate::i18n::tr;
use crate::screenshot_entry::{self, MENU_ALL, MENU_MORE, MENU_SCREENSHOT, ShotAction};

pub const RECENT_COUNT: usize = 4;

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
        let visible: Vec<_> = MENU_ALL
            .iter()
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
        ShotAction::AllInOne => Some("quick-capture"),
        ShotAction::Area => Some("area"),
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
        ShotAction::AllInOne => return None,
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
        ShotAction::CaptureHistory | ShotAction::RestoreLastCapture => "clock.arrow.circlepath",
        ShotAction::ToggleOverlays | ShotAction::SaveAllOverlays | ShotAction::CloseAllOverlays => {
            "rectangle.stack"
        }
    })
}

fn row(action: ShotAction, title: &str, menu: &ShotMenu) -> Entry {
    Entry::Item {
        title: title.into(),
        item: Some(TrayItem::Shot(action)),
        enabled: menu.available.contains(&action),
        icon: icon(action).and_then(menu_icon),
        accelerator: None,
    }
}

/// Under the Screenshot header the target alone says it, as under Record.
fn section_title(action: ShotAction, menu: &ShotMenu) -> &'static str {
    match action {
        ShotAction::Area => tr::tray::row::area(),
        ShotAction::Window => tr::tray::row::window(),
        ShotAction::Fullscreen => tr::tray::row::display(),
        ShotAction::Scrolling => tr::tray::row::scrolling(),
        _ => action.menu_title(menu.desktop_icons_hidden),
    }
}

fn shown(action: ShotAction, menu: &ShotMenu) -> Option<Entry> {
    menu.visible
        .contains(&action)
        .then(|| row(action, section_title(action, menu), menu))
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecentCapture {
    pub item: HistoryItem,
    pub thumbnail: Option<Vec<u8>>,
}

struct Recent(Vec<RecentCapture>);

impl Global for Recent {}

/// The newest captures the history band would show, thumbnails decoded.
/// Blocking: the menu's background scan runs it.
pub fn scan_recent() -> Vec<RecentCapture> {
    capture_history::recent(RECENT_COUNT)
        .into_iter()
        .map(|item| RecentCapture {
            thumbnail: item
                .thumbnail
                .as_deref()
                .and_then(super::load_thumbnail_png),
            item,
        })
        .collect()
}

pub fn set_recent(recent: Vec<RecentCapture>, cx: &mut App) {
    cx.set_global(Recent(recent));
}

pub fn recent(cx: &App) -> Vec<RecentCapture> {
    cx.try_global::<Recent>()
        .map(|recent| recent.0.clone())
        .unwrap_or_default()
}

/// A Recent row: the capture comes back the way the history band restores
/// it (a screenshot or Studio recording to the card stack).
pub fn open_recent(bundle: &Path, cx: &mut App) {
    match recent(cx)
        .into_iter()
        .find(|recent| recent.item.bundle == bundle)
    {
        Some(recent) if capture_history::still_listed(&recent.item) => {
            capture_history::restore(&recent.item, cx)
        }
        Some(_) => {
            tracing::info!("menu Recent row left history; rescanning");
            super::refresh_previous(cx);
        }
        None => tracing::warn!("menu Recent row no longer in the list"),
    }
}

fn recent_title(item: &HistoryItem) -> String {
    let kind = if item.kind == Kind::Screenshot {
        crate::streaming_mode::TitleKind::Screenshot
    } else {
        crate::streaming_mode::TitleKind::Recording
    };
    super::truncate_title(&crate::streaming_mode::title(kind, &item.name))
}

pub fn entries(menu: &ShotMenu, recent: &[RecentCapture]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = shown(ShotAction::AllInOne, menu).into_iter().collect();

    entries.push(Entry::SectionHeader {
        title: tr::tray::section::screenshot().into(),
    });
    entries.extend(
        MENU_SCREENSHOT
            .iter()
            .filter_map(|action| shown(*action, menu)),
    );
    let mut more = Vec::new();
    for group in MENU_MORE {
        let rows: Vec<_> = group
            .iter()
            .filter_map(|action| shown(*action, menu))
            .collect();
        if rows.is_empty() {
            continue;
        }
        if !more.is_empty() {
            more.push(Entry::Separator);
        }
        more.extend(rows);
    }
    if !more.is_empty() {
        entries.push(Entry::Submenu {
            title: tr::tray::section::more().into(),
            enabled: true,
            items: more,
            icon: None,
        });
    }

    entries.push(Entry::SectionHeader {
        title: tr::tray::section::record().into(),
    });
    entries.extend([
        Entry::icon_item(tr::tray::row::area(), TrayItem::RecordArea, "area"),
        Entry::icon_item(tr::tray::row::window(), TrayItem::RecordWindow, "window"),
        Entry::icon_item(tr::tray::row::display(), TrayItem::RecordDisplay, "display"),
    ]);

    // The open pins' rows (`super::pins`) join this one.
    if let Some(pin_image) = shown(ShotAction::PinImage, menu) {
        entries.push(Entry::SectionHeader {
            title: tr::tray::section::pins().into(),
        });
        entries.push(pin_image);
    }

    entries.push(Entry::Separator);
    entries.push(Entry::SectionHeader {
        title: tr::tray::section::recent().into(),
    });
    entries.extend(recent.iter().map(|recent| {
        Entry::Item {
            title: recent_title(&recent.item),
            item: Some(TrayItem::Recent(recent.item.bundle.clone())),
            enabled: true,
            icon: recent
                .thumbnail
                .clone()
                .filter(|_| !crate::streaming_mode::enabled()),
            accelerator: None,
        }
    }));
    entries.extend(shown(ShotAction::CaptureHistory, menu));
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
/// Screenshot", which Screenshot Display covers) leave; the block's Record
/// section has the same three targets in every mode, so nothing is listed
/// twice.
pub fn insert(entries: &mut Vec<Entry>, block: Vec<Entry>) {
    if block.is_empty() {
        return;
    }
    let at = entries
        .iter()
        .position(is_mode_row)
        .or_else(|| {
            entries.iter().position(|entry| {
                matches!(
                    entry,
                    Entry::Item {
                        item: Some(TrayItem::ViewAllRecordings | TrayItem::ViewAllScreenshots),
                        ..
                    }
                )
            })
        })
        .unwrap_or(entries.len());
    let had_mode_rows = entries.iter().any(is_mode_row);
    entries.retain(|entry| !is_mode_row(entry));
    let mut block = block;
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
    let all = MENU_ALL.iter().copied();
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
                Entry::Item { title, .. } => title.clone(),
                Entry::Submenu { title, items, .. } => {
                    format!("{title} > {}", titles(items).join(" | "))
                }
                Entry::SectionHeader { title } => format!("[{title}]"),
                Entry::ModePicker { .. } => "mode".to_string(),
            })
            .collect()
    }

    fn more() -> String {
        let mut rows = vec!["Screenshot with Timer", "Edit an Image\u{2026}"];
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            rows.extend(["-", "Hide Desktop Icons"]);
        }
        format!("More > {}", rows.join(" | "))
    }

    fn recent_item(name: &str) -> RecentCapture {
        RecentCapture {
            item: HistoryItem {
                kind: Kind::Screenshot,
                bundle: format!("/tmp/{name}.cap").into(),
                path: format!("/tmp/{name}.cap/original.png").into(),
                created_millis: 0.,
                thumbnail: None,
                name: name.into(),
            },
            thumbnail: Some(vec![1, 2, 3]),
        }
    }

    #[test]
    fn three_sections_then_recent() {
        let recent = [recent_item("one"), recent_item("two")];
        assert_eq!(
            titles(&entries(&ShotMenu::everything(), &recent)),
            [
                "Quick Capture".to_string(),
                "[Screenshot]".into(),
                "Area".into(),
                "Window".into(),
                "Display".into(),
                "Scrolling".into(),
                "Copy Text from Screen".into(),
                more(),
                "[Record]".into(),
                "Area".into(),
                "Window".into(),
                "Display".into(),
                "[Pins]".into(),
                "Pin an Image\u{2026}".into(),
                "-".into(),
                "[Recent]".into(),
                "one".into(),
                "two".into(),
                "Recent Captures\u{2026}".into(),
            ]
        );
    }

    #[test]
    fn recent_rows_carry_their_thumbnail_and_restore_their_bundle() {
        let rows = entries(&ShotMenu::everything(), &[recent_item("one")]);
        let row = rows
            .iter()
            .find(|entry| {
                matches!(
                    entry,
                    Entry::Item {
                        item: Some(TrayItem::Recent(_)),
                        ..
                    }
                )
            })
            .unwrap();
        let Entry::Item { item, icon, .. } = row else {
            unreachable!()
        };
        assert_eq!(item, &Some(TrayItem::Recent("/tmp/one.cap".into())));
        assert_eq!(icon.as_deref(), Some(&[1u8, 2, 3][..]));
    }

    #[test]
    fn same_area_again_joins_more_once_there_is_one() {
        let mut menu = ShotMenu::everything();
        menu.visible.push(ShotAction::PreviousArea);
        menu.available.push(ShotAction::PreviousArea);
        let titles = titles(&entries(&menu, &[]));
        let more = titles
            .iter()
            .find(|title| title.starts_with("More > "))
            .unwrap();
        assert!(more.starts_with("More > Screenshot with Timer | Same Area Again | "));
    }

    #[test]
    fn rows_without_their_feature_are_greyed_in_place() {
        let mut menu = ShotMenu::everything();
        menu.available
            .retain(|action| *action != ShotAction::Scrolling);
        let rows = entries(&menu, &[]);
        let scrolling = rows
            .iter()
            .find(|entry| {
                matches!(
                    entry,
                    Entry::Item {
                        item: Some(TrayItem::Shot(ShotAction::Scrolling)),
                        ..
                    }
                )
            })
            .unwrap();
        assert!(matches!(scrolling, Entry::Item { enabled: false, .. }));
        assert_eq!(rows.len(), entries(&ShotMenu::everything(), &[]).len());
    }

    #[test]
    fn hidden_desktop_icons_read_show() {
        let mut menu = ShotMenu::everything();
        menu.desktop_icons_hidden = true;
        let titles = titles(&entries(&menu, &[])).join("\n");
        assert_eq!(
            titles.contains("Show Desktop Icons"),
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
        assert!(!titles.contains("Hide Desktop Icons"));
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

    /// The block replaces the mode's capture rows in every mode: Record Area,
    /// Window and Display appear once, under Record, and the rows after it
    /// (Previous, Settings) stay.
    #[test]
    fn the_block_takes_the_place_of_the_mode_rows() {
        for mode in [Mode::Studio, Mode::Instant, Mode::Screenshot] {
            let mut menu = super::super::build_menu(mode, "0.1.0");
            insert(&mut menu, entries(&ShotMenu::everything(), &[]));
            let titles = titles(&menu);
            assert_eq!(
                mode_rows(&menu),
                vec![
                    TrayItem::RecordArea,
                    TrayItem::RecordWindow,
                    TrayItem::RecordDisplay
                ],
                "{mode:?}"
            );
            assert!(!titles.iter().any(|title| title.starts_with("Screenshot ")));
            assert!(!titles.iter().any(|title| title == "Take a Screenshot"));
            let quick = titles
                .iter()
                .position(|title| title == "Quick Capture")
                .unwrap();
            assert_eq!(titles[quick - 1], "-");
            let library = titles
                .iter()
                .position(|title| title == "Library\u{2026}")
                .unwrap();
            assert_eq!(titles[library - 1], "Recent Captures\u{2026}");
            assert_eq!(titles[library + 1], "-");
            assert!(titles.iter().any(|title| title == "Settings\u{2026}"));
        }
    }

    #[test]
    fn every_row_carries_its_shortcut_slot() {
        for action in MENU_ALL {
            let hotkey = crate::hotkeys::HotkeyAction::for_shot(action);
            assert_eq!(
                super::super::hotkey_action(&TrayItem::Shot(action)),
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
