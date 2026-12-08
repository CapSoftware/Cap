//! The app menu on Linux, opened from the main window's header.
//!
//! gpui on Linux keeps the menu bar model `menus::build_menus` builds but never
//! draws it, so About, Check for updates and Quit had nowhere to be clicked.
//! This menu holds those three, and each row runs what the macOS app menu row
//! runs. A tray cannot be the only home for them: GNOME without the
//! AppIndicator extension has no tray host.

use std::{cell::Cell, rc::Rc};

use gpui::{App, Bounds, FocusHandle, Pixels};

use crate::{i18n::tr, ui, updates::UpdateStatus};

/// The header label tooltip's slot for the menu button. Beyond the header's
/// own slots, so it never indexes their arrays.
pub(crate) const HEADER_SLOT: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    About,
    Update,
    Quit,
}

pub(crate) const ROWS: [Row; 3] = [Row::About, Row::Update, Row::Quit];

pub(crate) struct HeaderMenu {
    pub(crate) open: Option<ui::MenuState>,
    pub(crate) bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) focus: FocusHandle,
}

impl HeaderMenu {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            open: None,
            bounds: Rc::new(Cell::new(None)),
            focus: cx.focus_handle().tab_stop(true),
        }
    }
}

pub(crate) fn label() -> &'static str {
    tr::main::header::menu()
}

/// The update row reads as the Settings sidebar's update link does, so the
/// two never disagree about what clicking does.
fn update_label(status: &UpdateStatus) -> String {
    match status {
        UpdateStatus::Idle | UpdateStatus::Available { .. } => {
            tr::settings::sidebar::check_for_updates().to_string()
        }
        UpdateStatus::Checking => tr::settings::sidebar::checking_for_updates().to_string(),
        UpdateStatus::Downloading {
            version,
            fraction: Some(fraction),
        } => tr::settings::sidebar::downloading_progress(
            version,
            (fraction * 100.).round() as u32,
        ),
        UpdateStatus::Downloading { version, .. } => {
            tr::settings::sidebar::downloading(version)
        }
        UpdateStatus::Ready { version } | UpdateStatus::Installed { version, .. } => {
            tr::settings::sidebar::restart_to_update(version)
        }
        UpdateStatus::Installing { version } => tr::settings::sidebar::installing(version),
    }
}

fn row_label(row: Row, status: &UpdateStatus) -> String {
    match row {
        Row::About => tr::menu::app::about().to_string(),
        Row::Update => update_label(status),
        Row::Quit => tr::menu::app::quit().to_string(),
    }
}

pub(crate) fn items(status: &UpdateStatus) -> Vec<ui::MenuItem> {
    ROWS.iter()
        .map(|row| ui::MenuItem::new(row_label(*row, status), false))
        .collect()
}

/// Runs a row. Deferred by the caller: Quit can close every window, and the
/// row's click arrives inside the main window's update.
pub(crate) fn choose(index: usize, cx: &mut App) {
    let Some(row) = ROWS.get(index).copied() else {
        return;
    };
    tracing::info!(?row, "linux app menu row chosen");
    match row {
        Row::About => crate::platform::show_about_panel(
            crate::menus::APP_NAME,
            crate::menus::app_version(),
        ),
        // The Settings sidebar's update link, unchanged.
        Row::Update => {
            if matches!(
                crate::updates::status(cx),
                UpdateStatus::Ready { .. } | UpdateStatus::Installed { .. }
            ) {
                crate::updates::install_and_relaunch(cx);
            } else {
                crate::updates::check_manually(cx);
            }
        }
        // The macOS app menu's Quit: a recording is stopped and saved first,
        // and a meeting asks before it ends.
        Row::Quit => crate::menus::quit(crate::menus::QuitSource::AppMenu, cx),
    }
}

/// The About dialog's text: the version, then the lines the macOS About panel
/// shows under it.
pub(crate) fn about_message(version: &str) -> String {
    format!(
        "{}\n\nCopyright \u{a9} 2023-present Cap Software, Inc.\n{}",
        tr::menu::about::version(version),
        tr::menu::about::licensed(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;

    #[test]
    fn rows_are_about_update_quit() {
        let labels: Vec<String> = items(&UpdateStatus::Idle)
            .into_iter()
            .map(|item| item.label.to_string())
            .collect();
        assert_eq!(labels, ["About Cap", "Check for updates", "Quit Cap"]);
        assert!(
            items(&UpdateStatus::Idle)
                .iter()
                .all(|item| !item.checked && item.keys.is_none())
        );
    }

    #[test]
    fn the_update_row_follows_the_update_status() {
        let version = Version::new(0, 7, 1);
        let label = |status: UpdateStatus| items(&status)[1].label.to_string();
        assert_eq!(label(UpdateStatus::Checking), "Checking for updates…");
        assert_eq!(
            label(UpdateStatus::Available {
                version: version.clone()
            }),
            "Check for updates"
        );
        assert_eq!(
            label(UpdateStatus::Downloading {
                version: version.clone(),
                fraction: Some(0.42),
            }),
            "Downloading v0.7.1… 42%"
        );
        assert_eq!(
            label(UpdateStatus::Ready {
                version: version.clone()
            }),
            "Restart to update to v0.7.1"
        );
        assert_eq!(
            label(UpdateStatus::Installing { version }),
            "Installing v0.7.1…"
        );
    }

    #[test]
    fn about_names_the_version_and_licence() {
        assert_eq!(
            about_message("0.7.0"),
            "Version 0.7.0\n\nCopyright \u{a9} 2023-present Cap Software, Inc.\nLicensed under AGPL-3.0"
        );
    }
}
