//! The menu bar's pinned screenshot rows.

use gpui::App;

use super::{Entry, TrayItem};
use crate::{i18n::tr, pinned_screenshots};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PinMenu {
    pub supported: bool,
    pub has_pins: bool,
    pub hidden: bool,
    pub locked: bool,
}

pub fn state(cx: &App) -> PinMenu {
    PinMenu {
        supported: pinned_screenshots::SUPPORTED,
        has_pins: pinned_screenshots::has_pins(cx),
        hidden: pinned_screenshots::pins_hidden(cx),
        locked: pinned_screenshots::any_locked(cx),
    }
}

/// "Pin to the Screen..." and "Pin Last Screenshot" always; the rows that act
/// on open pins only while there are some.
pub fn entries(menu: &PinMenu) -> Vec<Entry> {
    if !menu.supported {
        return Vec::new();
    }
    let mut entries = vec![
        Entry::item(tr::pinned_screenshots::tray::pin_image(), TrayItem::PinImage),
        Entry::item(
            tr::pinned_screenshots::tray::pin_last(),
            TrayItem::PinLastScreenshot,
        ),
    ];
    if menu.has_pins {
        let toggle = if menu.hidden {
            tr::pinned_screenshots::tray::show_pins()
        } else {
            tr::pinned_screenshots::tray::hide_pins()
        };
        entries.push(Entry::item(toggle, TrayItem::TogglePins));
        if menu.locked {
            entries.push(Entry::item(
                tr::pinned_screenshots::tray::unlock_pins(),
                TrayItem::UnlockPins,
            ));
        }
        entries.push(Entry::item(
            tr::pinned_screenshots::tray::close_all(),
            TrayItem::CloseAllPins,
        ));
    }
    entries
}

/// Right after "View all screenshots", in the library group.
pub fn insert(entries: &mut Vec<Entry>, pins: Vec<Entry>) {
    if pins.is_empty() {
        return;
    }
    let at = entries
        .iter()
        .position(|entry| {
            matches!(
                entry,
                Entry::Item {
                    item: Some(TrayItem::ViewAllScreenshots),
                    ..
                }
            )
        })
        .map_or(entries.len(), |index| index + 1);
    entries.splice(at..at, pins);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(entries: &[Entry]) -> Vec<TrayItem> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item { item, .. } => item.clone(),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rows_follow_the_open_pins() {
        let base = PinMenu {
            supported: true,
            ..PinMenu::default()
        };
        assert_eq!(
            items(&entries(&base)),
            vec![TrayItem::PinImage, TrayItem::PinLastScreenshot]
        );
        let open = PinMenu {
            has_pins: true,
            ..base
        };
        assert_eq!(
            items(&entries(&open)),
            vec![
                TrayItem::PinImage,
                TrayItem::PinLastScreenshot,
                TrayItem::TogglePins,
                TrayItem::CloseAllPins,
            ]
        );
        let locked = PinMenu {
            locked: true,
            ..open
        };
        assert!(items(&entries(&locked)).contains(&TrayItem::UnlockPins));
        assert!(entries(&PinMenu::default()).is_empty());
    }

    #[test]
    fn the_toggle_says_what_it_will_do() {
        let title = |hidden| match &entries(&PinMenu {
            supported: true,
            has_pins: true,
            hidden,
            locked: false,
        })[2]
        {
            Entry::Item { title, .. } => title.clone(),
            _ => String::new(),
        };
        assert_eq!(title(false), tr::pinned_screenshots::tray::hide_pins());
        assert_eq!(title(true), tr::pinned_screenshots::tray::show_pins());
    }

    #[test]
    fn rows_go_after_view_all_screenshots() {
        let mut menu = super::super::build_menu(
            crate::main_window::Mode::Studio,
            &[],
            "0.0.0",
        );
        let pins = entries(&PinMenu {
            supported: true,
            ..PinMenu::default()
        });
        insert(&mut menu, pins);
        let all = items(&menu);
        let screenshots = all
            .iter()
            .position(|item| *item == TrayItem::ViewAllScreenshots)
            .unwrap();
        assert_eq!(all[screenshots + 1], TrayItem::PinImage);
        assert_eq!(all[screenshots + 2], TrayItem::PinLastScreenshot);
    }
}
