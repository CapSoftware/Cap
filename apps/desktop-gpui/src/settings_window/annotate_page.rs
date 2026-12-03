use gpui::{Context, IntoElement as _};
use serde_json::Value;

use super::SettingsWindow;
use crate::i18n::tr;
use crate::screenshot_tools::{self as tools, ToolSettings};

impl SettingsWindow {
    pub(super) fn render_annotate_settings(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let settings = ToolSettings::load();
        let rows = vec![
            self.annotate_toggle(
                "annotate-inverse-arrow",
                tr::screenshot_tools::settings::inverse_arrow(),
                Some(tr::screenshot_tools::settings::inverse_arrow_description()),
                tools::keys::INVERSE_ARROW,
                settings.inverse_arrow,
                cx,
            ),
            self.annotate_toggle(
                "annotate-smooth-drawing",
                tr::screenshot_tools::settings::smooth_drawing(),
                None,
                tools::keys::SMOOTH_DRAWING,
                settings.smooth_drawing,
                cx,
            ),
            crate::screenshot_canvas::settings::remember_background_row(self, cx),
            self.annotate_toggle(
                "annotate-draw-shadow",
                tr::screenshot_tools::settings::draw_shadow(),
                None,
                tools::keys::DRAW_SHADOW,
                settings.draw_shadow,
                cx,
            ),
            crate::screenshot_canvas::settings::auto_expand_row(self, cx),
            self.annotate_toggle(
                "annotate-color-names",
                tr::screenshot_tools::settings::show_color_names(),
                None,
                tools::keys::SHOW_COLOR_NAMES,
                settings.show_color_names,
                cx,
            ),
        ];
        self.section(
            tr::screenshot_tools::settings::title(),
            Some(tr::screenshot_tools::settings::description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
        .into_any_element()
    }

    fn annotate_toggle(
        &self,
        id: &'static str,
        label: &'static str,
        description: Option<&'static str>,
        key: &'static str,
        checked: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.setting_row(
            label,
            description,
            self.toggle(id, label, checked, cx, move |_this, cx| {
                crate::store::set_store_setting(tools::SECTION, key, Value::from(!checked));
                cx.notify();
            })
            .into_any_element(),
        )
    }
}
