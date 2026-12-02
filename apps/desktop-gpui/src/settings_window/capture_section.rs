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

impl SettingsWindow {
    pub(super) fn render_capture_settings(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = CaptureSettings::load();
        let this = cx.entity().downgrade();
        let mut capture_rows = Vec::new();
        if capture::FREEZE_SUPPORTED {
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

        let choices = timer_choices(settings.timer_seconds);
        let timer = ui::SegmentedControl::settings(
            &self.theme,
            "screenshot-timer-interval",
            choices
                .iter()
                .map(|seconds| {
                    ui::SegmentOption::new(
                        tr::capture_overlay::settings::timer_value(*seconds),
                        *seconds == settings.timer_seconds,
                    )
                })
                .collect(),
        )
        .on_select({
            let this = this.clone();
            move |index: &usize, _window, cx| {
                if let Some(seconds) = choices.get(*index) {
                    capture::set_timer_seconds(*seconds);
                }
                this.update(cx, |_, cx| cx.notify()).ok();
            }
        });
        if capture::SELF_TIMER_SUPPORTED {
            capture_rows.push(self.setting_row(
                tr::capture_overlay::settings::timer_label(),
                Some(tr::capture_overlay::settings::timer_description()),
                timer.into_any_element(),
            ));
        }

        if capture::CURSOR_SUPPORTED {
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
                        cx.notify();
                    },
                )
                .into_any_element(),
            ));
        }
        capture_rows.push(self.setting_row(
            tr::capture_overlay::settings::coordinates_label(),
            Some(tr::capture_overlay::settings::coordinates_description()),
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

        let crosshair = ui::SegmentedControl::settings(
            &self.theme,
            "screenshot-crosshair-mode",
            CrosshairMode::ALL
                .iter()
                .map(|mode| ui::SegmentOption::new(mode.label(), *mode == settings.crosshair))
                .collect(),
        )
        .on_select(move |index: &usize, _window, cx| {
            if let Some(mode) = CrosshairMode::ALL.get(*index) {
                capture::set_crosshair(*mode);
            }
            this.update(cx, |_, cx| cx.notify()).ok();
        });
        let mut crosshair_rows = vec![self.setting_row(
            tr::capture_overlay::settings::crosshair_label(),
            Some(tr::capture_overlay::settings::crosshair_description()),
            crosshair.into_any_element(),
        )];
        if capture::MAGNIFIER_SUPPORTED {
            let needs_crosshair = settings.crosshair == CrosshairMode::Disabled;
            crosshair_rows.push(self.setting_row(
                tr::capture_overlay::settings::magnifier_label(),
                Some(tr::capture_overlay::settings::magnifier_description()),
                self.toggle(
                    "screenshot-show-magnifier",
                    tr::capture_overlay::settings::magnifier_label(),
                    settings.magnifier && !needs_crosshair,
                    cx,
                    move |_, cx| {
                        if !needs_crosshair {
                            capture::set_magnifier(!settings.magnifier);
                            cx.notify();
                        }
                    },
                )
                .disabled(&self.theme, needs_crosshair)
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
