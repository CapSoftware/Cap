//! Settings > General > Pinned screenshots.

use gpui::{AnyElement, Context, IntoElement as _};

use super::PinSettings;
use crate::{i18n::tr, settings_window::SettingsWindow};

#[derive(Clone, Copy)]
enum Field {
    RoundedCorners,
    Shadow,
    Border,
}

impl Field {
    fn get(self, settings: &PinSettings) -> bool {
        match self {
            Self::RoundedCorners => settings.rounded_corners,
            Self::Shadow => settings.shadow,
            Self::Border => settings.border,
        }
    }

    fn toggled(self, mut settings: PinSettings) -> PinSettings {
        match self {
            Self::RoundedCorners => settings.rounded_corners = !settings.rounded_corners,
            Self::Shadow => settings.shadow = !settings.shadow,
            Self::Border => settings.border = !settings.border,
        }
        settings
    }
}

/// The section, or nothing where pins are not available.
pub fn section(view: &SettingsWindow, cx: &mut Context<SettingsWindow>) -> Option<AnyElement> {
    if !super::available() {
        return None;
    }
    let current = super::settings(cx);
    let row =
        |id: &'static str, label: &'static str, field: Field, cx: &mut Context<SettingsWindow>| {
            view.setting_row(
                label,
                None,
                view.toggle(id, label, field.get(&current), cx, move |_, cx| {
                    let next = field.toggled(super::settings(cx));
                    super::set_settings(next, cx);
                    cx.notify();
                })
                .into_any_element(),
            )
        };
    let mut rows = vec![row(
        "pin-rounded-corners",
        tr::pinned_screenshots::settings::rounded_corners(),
        Field::RoundedCorners,
        cx,
    )];
    if super::SHADOW_SUPPORTED {
        rows.push(row(
            "pin-shadow",
            tr::pinned_screenshots::settings::shadow(),
            Field::Shadow,
            cx,
        ));
    }
    // X11 with no compositing manager: pins draw no shadow, so the Shadow
    // row just added goes.
    #[cfg(target_os = "linux")]
    if !super::linux_shadow::active() {
        rows.pop();
    }
    rows.push(row(
        "pin-border",
        tr::pinned_screenshots::settings::border(),
        Field::Border,
        cx,
    ));
    Some(
        view.section(
            tr::pinned_screenshots::settings::title(),
            Some(tr::pinned_screenshots::settings::description()),
            None,
            vec![view.rows(rows).into_any_element()],
        )
        .into_any_element(),
    )
}
