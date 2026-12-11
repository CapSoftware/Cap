//! Settings › Screenshots: the Capture and Crosshair sections, above the
//! library. They read and write [`crate::capture_overlay`]'s own store
//! section.

use gpui::{Context, IntoElement};

use super::SettingsWindow;
use crate::capture_overlay::{self as capture, CaptureSettings, CrosshairMode};
use crate::i18n::tr;
use crate::ui;

/// The timer choices, plus a saved interval that is not one of them.
fn timer_choices(current: u32) -> Vec<u32> {
    let mut choices = capture::TIMER_CHOICES.to_vec();
    if !choices.contains(&current) {
        choices.push(current);
        choices.sort_unstable();
    }
    choices
}

/// The self-timer popup: the choices, check-marked on the one in force.
pub(super) fn timer_menu_items() -> Vec<ui::MenuItem> {
    let current = CaptureSettings::load().timer_seconds;
    timer_choices(current)
        .into_iter()
        .map(|seconds| {
            ui::MenuItem::new(
                tr::capture_overlay::settings::timer_value(seconds),
                seconds == current,
            )
        })
        .collect()
}

pub(super) fn choose_timer(index: usize, cx: &mut Context<SettingsWindow>) {
    let current = CaptureSettings::load().timer_seconds;
    if let Some(seconds) = timer_choices(current).get(index) {
        capture::set_timer_seconds(*seconds);
    }
    cx.notify();
}

/// The crosshair popup, in the reference's order.
pub(super) fn crosshair_menu_items() -> Vec<ui::MenuItem> {
    let current = CaptureSettings::load().crosshair;
    CrosshairMode::ALL
        .iter()
        .map(|mode| ui::MenuItem::new(mode.label(), *mode == current))
        .collect()
}

pub(super) fn choose_crosshair(index: usize, cx: &mut Context<SettingsWindow>) {
    if let Some(mode) = CrosshairMode::ALL.get(index) {
        capture::set_crosshair(*mode);
    }
    cx.notify();
}

impl SettingsWindow {
    pub(super) fn render_capture_settings(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = CaptureSettings::load();
        let mut capture_rows = Vec::new();
        if capture::freeze_supported() {
            capture_rows.push(self.setting_row(
                tr::capture_overlay::settings::freeze_label(),
                Some(tr::capture_overlay::settings::freeze_description()),
                self.toggle(
                    "screenshot-freeze-screen",
                    tr::capture_overlay::settings::freeze_label(),
                    settings.freeze,
                    cx,
                    move |_, cx| {
                        capture::set_freeze(!settings.freeze);
                        cx.notify();
                    },
                )
                .into_any_element(),
            ));
        }

        let timer = self.select(
            "screenshot-timer-interval",
            tr::capture_overlay::settings::timer_value(settings.timer_seconds),
            super::MenuKind::ScreenshotTimer,
            cx,
        );
        if capture::self_timer_supported() {
            capture_rows.push(self.setting_row(
                tr::capture_overlay::settings::timer_label(),
                None,
                timer.into_any_element(),
            ));
        }

        if capture::cursor_supported() {
            capture_rows.push(self.setting_row(
                tr::capture_overlay::settings::cursor_label(),
                Some(tr::capture_overlay::settings::cursor_description()),
                self.toggle(
                    "screenshot-show-cursor",
                    tr::capture_overlay::settings::cursor_label(),
                    settings.show_cursor,
                    cx,
                    move |_, cx| {
                        capture::set_show_cursor(!settings.show_cursor);
                        #[cfg(target_os = "linux")]
                        if !settings.show_cursor {
                            crate::wayland_cursor_grant::ask(cx);
                        }
                        cx.notify();
                    },
                )
                .into_any_element(),
            ));
        }
        capture_rows.push(self.setting_row(
            tr::capture_overlay::settings::coordinates_label(),
            None,
            self.toggle(
                "screenshot-show-coordinates",
                tr::capture_overlay::settings::coordinates_label(),
                settings.show_coordinates,
                cx,
                move |_, cx| {
                    capture::set_show_coordinates(!settings.show_coordinates);
                    cx.notify();
                },
            )
            .into_any_element(),
        ));

        let crosshair = self.select(
            "screenshot-crosshair-mode",
            settings.crosshair.label(),
            super::MenuKind::CrosshairMode,
            cx,
        );
        let mut crosshair_rows = vec![self.setting_row(
            tr::capture_overlay::settings::crosshair_label(),
            None,
            crosshair.into_any_element(),
        )];
        if capture::magnifier_supported() {
            // The magnifier shows on its own setting, crosshair lines or not.
            crosshair_rows.push(self.setting_row(
                tr::capture_overlay::settings::magnifier_label(),
                None,
                self.toggle(
                    "screenshot-show-magnifier",
                    tr::capture_overlay::settings::magnifier_label(),
                    settings.magnifier,
                    cx,
                    move |_, cx| {
                        capture::set_magnifier(!settings.magnifier);
                        cx.notify();
                    },
                )
                .into_any_element(),
            ));
        }

        vec![
            self.section(
                tr::capture_overlay::settings::capture_title(),
                None,
                None,
                vec![self.rows(capture_rows).into_any_element()],
            )
            .into_any_element(),
            self.section(
                tr::capture_overlay::settings::crosshair_title(),
                None,
                None,
                vec![self.rows(crosshair_rows).into_any_element()],
            )
            .into_any_element(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::timer_choices;

    #[test]
    fn the_timer_offers_its_choices_and_keeps_a_saved_odd_interval() {
        assert_eq!(timer_choices(5), vec![2, 5, 10, 15]);
        assert_eq!(timer_choices(7), vec![2, 5, 7, 10, 15]);
        assert_eq!(timer_choices(99), vec![2, 5, 10, 15, 99]);
    }
}
