//! Settings › Screenshots: the Capture and Crosshair sections, above the
//! library. They read and write [`crate::capture_overlay`]'s own store
//! section.

use gpui::{Context, IntoElement, ParentElement as _, Styled as _, div, px};

use super::SettingsWindow;
use crate::capture_overlay::{self as capture, CaptureSettings, CrosshairMode};
use crate::i18n::tr;
use crate::ui;

impl SettingsWindow {
    pub(super) fn render_capture_settings(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = CaptureSettings::load();
        let mut capture_rows = vec![self.setting_row(
            tr::capture_overlay::settings::timer_label(),
            Some(tr::capture_overlay::settings::timer_description()),
            self.render_timer_stepper(settings.timer_seconds, cx)
                .into_any_element(),
        )];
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

        let crosshair = ui::SegmentedControl::settings(
            &self.theme,
            "screenshot-crosshair-mode",
            CrosshairMode::ALL
                .iter()
                .map(|mode| ui::SegmentOption::new(mode.label(), *mode == settings.crosshair))
                .collect(),
        )
        .on_select({
            let this = cx.entity().downgrade();
            move |index: &usize, _window, cx| {
                if let Some(mode) = CrosshairMode::ALL.get(*index) {
                    capture::set_crosshair(*mode);
                }
                this.update(cx, |_, cx| cx.notify()).ok();
            }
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

    /// `−  5 s  +`, from 1 to 99 seconds.
    fn render_timer_stepper(&self, seconds: u32, cx: &mut Context<Self>) -> impl IntoElement {
        let mut step = |id: &'static str, label: &'static str, next: u32, disabled: bool| {
            self.button(
                id,
                (ui::ButtonVariant::Gray, None),
                label,
                disabled,
                cx,
                move |_, _, cx| {
                    capture::set_timer_seconds(next);
                    cx.notify();
                },
            )
            .height(px(28.))
        };
        let down = step(
            "screenshot-timer-down",
            "\u{2212}",
            seconds.saturating_sub(1),
            seconds <= capture::TIMER_MIN,
        );
        let up = step(
            "screenshot-timer-up",
            "+",
            seconds + 1,
            seconds >= capture::TIMER_MAX,
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(down)
            .child(
                div()
                    .min_w(px(44.))
                    .flex()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(self.theme.settings_text())
                    .child(tr::capture_overlay::settings::timer_value(seconds)),
            )
            .child(up)
    }
}
