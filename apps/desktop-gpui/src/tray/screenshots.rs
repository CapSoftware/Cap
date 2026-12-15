//! The capture block of the menu bar menu: Quick Capture, a Screenshot
//! section (rarer actions under More), a Record section with the same three
//! targets, Pins, and Recent with the newest captures as thumbnails. It
//! replaces the mode-dependent capture rows and "Take a Screenshot".

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use gpui::{App, Global, Task};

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
    source_digest: Option<[u8; 32]>,
}

struct Recent(Vec<RecentCapture>);

impl Global for Recent {}

/// The newest captures the history band would show, thumbnails decoded.
/// Blocking: the menu's background scan runs it.
pub fn scan_recent(prior: &[RecentCapture]) -> Vec<RecentCapture> {
    recent_icons(capture_history::recent(RECENT_COUNT), prior)
}

fn recent_icons(items: Vec<HistoryItem>, prior: &[RecentCapture]) -> Vec<RecentCapture> {
    use sha2::{Digest, Sha256};

    items
        .into_iter()
        .take(RECENT_COUNT)
        .map(|item| {
            let mut source_digest = None;
            let thumbnail = item.thumbnail.as_deref().and_then(|path| {
                super::load_thumbnail_with(path, |bytes| {
                    // Hashing large, poorly compressed images can cost more than decoding them.
                    if bytes.len() > 1024 * 1024 {
                        return None;
                    }
                    // A redaction can keep both the file length and timestamp. Hash
                    // the same bytes we would decode, never a separate read.
                    source_digest = Some(Sha256::digest(bytes).into());
                    prior
                        .iter()
                        .find(|row| {
                            row.item.thumbnail.as_deref() == Some(path)
                                && row.source_digest == source_digest
                        })?
                        .thumbnail
                        .clone()
                })
            });
            RecentCapture {
                item,
                thumbnail,
                source_digest,
            }
        })
        .collect()
}

struct NewDay {
    _task: Task<()>,
}

impl Global for NewDay {}

pub fn set_recent(recent: Vec<RecentCapture>, cx: &mut App) {
    cx.set_global(Recent(recent));
    // Row labels count days from when the menu was built, so it is built
    // again just after each local midnight.
    let task = cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(until_next_day(Local::now()))
                .await;
            cx.update(super::refresh_menu);
        }
    });
    cx.set_global(NewDay { _task: task });
}

fn until_next_day(now: DateTime<Local>) -> Duration {
    now.date_naive()
        .succ_opt()
        .and_then(|day| day.and_hms_opt(0, 0, 1))
        .and_then(|start| start.and_local_timezone(Local).earliest())
        .and_then(|start| (start - now).to_std().ok())
        .unwrap_or(Duration::from_secs(60 * 60))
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

/// A Recent row names no window or display: the kind, then when, in steps
/// that stay true while the menu sits built (a clock time today, then days).
fn recent_title(item: &HistoryItem, now: DateTime<Local>) -> String {
    let kind = if item.kind == Kind::Screenshot {
        tr::tray::recent::screenshot()
    } else {
        tr::tray::recent::recording()
    };
    let when = match DateTime::<Utc>::from_timestamp_millis(item.created_millis as i64) {
        Some(created) => {
            let days = (now.date_naive() - created.with_timezone(&Local).date_naive()).num_days();
            match days {
                ..=0 => crate::meetings_ui::live::model::clock(created),
                1 => tr::capture_history::yesterday().to_string(),
                days => tr::capture_history::days_ago(days as usize),
            }
        }
        None => String::new(),
    };
    if when.is_empty() {
        return kind.to_string();
    }
    tr::tray::recent::row(kind, &when)
}

pub fn entries(menu: &ShotMenu, recent: &[RecentCapture]) -> Vec<Entry> {
    let now = Local::now();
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
            title: recent_title(&recent.item, now),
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
        let mut rows = vec!["Screenshot with timer", "Edit an image\u{2026}"];
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            rows.extend(["-", "Hide desktop icons"]);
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
            source_digest: None,
        }
    }

    fn screenshot(path: &Path) -> HistoryItem {
        let mut item = recent_item("window").item;
        item.thumbnail = Some(path.into());
        item
    }

    fn window_png(path: &Path, color: u8, side: u32) {
        use image::ImageEncoder;
        let image = image::RgbaImage::from_fn(side, side, |x, _| {
            image::Rgba([color, 0, 0, if x < side / 2 { 0 } else { 255 }])
        });
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut bytes,
            image::codecs::png::CompressionType::Uncompressed,
            image::codecs::png::FilterType::NoFilter,
        )
        .write_image(&image, side, side, image::ExtendedColorType::Rgba8)
        .unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn recent_icons_keep_transparency_and_refresh_same_size_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        window_png(&path, 255, 64);
        let before = path.metadata().unwrap();
        let scan = |prior: &[RecentCapture]| recent_icons(vec![screenshot(&path)], prior);
        let cold = scan(&[]);
        let warm = scan(&cold);
        assert_eq!(cold, warm);
        let icon = image::load_from_memory(warm[0].thumbnail.as_ref().unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(icon.get_pixel(0, 0)[3], 0);
        assert_eq!(icon.get_pixel(31, 0)[3], 255);

        window_png(&path, 0, 64);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        assert_eq!(path.metadata().unwrap().len(), before.len());
        assert_eq!(
            path.metadata().unwrap().modified().unwrap(),
            before.modified().unwrap()
        );
        let edited = scan(&warm);
        assert_ne!(edited[0].thumbnail, warm[0].thumbnail);
        assert_eq!(edited, scan(&[]));
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(scan(&edited)[0].thumbnail.is_none());
        std::fs::remove_file(&path).unwrap();
        assert!(scan(&edited)[0].thumbnail.is_none());
    }

    #[test]
    fn large_recent_icons_decode_without_hashing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.png");
        window_png(&path, 255, 520);
        let visible = recent_icons(vec![screenshot(&path)], &[]);
        assert!(visible[0].source_digest.is_none());
        assert!(visible[0].thumbnail.is_some());
    }

    #[test]
    fn recent_icons_follow_visible_history_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        window_png(&path, 255, 64);
        let mut prior = recent_icons(vec![screenshot(&path)], &[]);
        let marker = vec![1, 2, 3];
        prior[0].thumbnail = Some(marker.clone());
        let other = dir.path().join("moved.png");
        std::fs::copy(&path, &other).unwrap();
        let mut items = vec![
            recent_item("stale").item,
            screenshot(&path),
            screenshot(&other),
        ];
        items.extend((0..RECENT_COUNT).map(|i| recent_item(&i.to_string()).item));
        let visible = recent_icons(items, &prior);
        assert_eq!(visible.len(), RECENT_COUNT);
        assert!(visible[0].thumbnail.is_none());
        assert_eq!(visible[1].thumbnail, Some(marker));
        assert_eq!(
            visible[2].thumbnail,
            super::super::load_thumbnail_png(&other)
        );
        assert!(recent_icons(Vec::new(), &visible).is_empty());
        prior[0].thumbnail = None;
        assert!(
            recent_icons(vec![screenshot(&path)], &prior)[0]
                .thumbnail
                .is_some()
        );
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
                "Copy text from screen".into(),
                more(),
                "[Record]".into(),
                "Area".into(),
                "Window".into(),
                "Display".into(),
                "[Pins]".into(),
                "Pin an image\u{2026}".into(),
                "-".into(),
                "[Recent]".into(),
                recent_title(&recent[0].item, Local::now()),
                recent_title(&recent[1].item, Local::now()),
                "Recent captures\u{2026}".into(),
            ]
        );
    }

    #[test]
    fn the_menu_is_rebuilt_just_after_midnight() {
        use chrono::TimeZone;
        let late = Local
            .with_ymd_and_hms(2026, 12, 6, 23, 59, 0)
            .single()
            .unwrap();
        assert_eq!(until_next_day(late), Duration::from_secs(61));
        let morning = Local
            .with_ymd_and_hms(2026, 12, 6, 9, 0, 0)
            .single()
            .unwrap();
        assert_eq!(
            until_next_day(morning),
            Duration::from_secs(15 * 60 * 60 + 1)
        );
    }

    #[test]
    fn recent_rows_say_the_kind_and_when_without_names() {
        let now = Local::now();
        let at = |days: i64| {
            let mut item = recent_item("Built-in Display (Area) 2026-12-06 06.48.12").item;
            item.created_millis = (now - chrono::Duration::days(days)).timestamp_millis() as f64;
            item
        };
        let today = at(0);
        let created = DateTime::<Utc>::from_timestamp_millis(today.created_millis as i64).unwrap();
        assert_eq!(
            recent_title(&today, now),
            format!(
                "Screenshot \u{b7} {}",
                crate::meetings_ui::live::model::clock(created)
            )
        );
        assert_eq!(recent_title(&at(1), now), "Screenshot \u{b7} Yesterday");
        assert_eq!(recent_title(&at(3), now), "Screenshot \u{b7} 3 days ago");
        let mut recording = at(3);
        recording.kind = Kind::Studio;
        assert_eq!(recent_title(&recording, now), "Recording \u{b7} 3 days ago");
        assert!(!recent_title(&today, now).contains("Display"));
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
        assert!(more.starts_with("More > Screenshot with timer | Same area again | "));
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
            titles.contains("Show desktop icons"),
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
        assert!(!titles.contains("Hide desktop icons"));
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
            assert!(!titles.iter().any(|title| title == "Take a screenshot"));
            let quick = titles
                .iter()
                .position(|title| title == "Quick Capture")
                .unwrap();
            assert_eq!(titles[quick - 1], "-");
            let library = titles
                .iter()
                .position(|title| title == "Library\u{2026}")
                .unwrap();
            assert_eq!(titles[library - 1], "Recent captures\u{2026}");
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
