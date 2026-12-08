use gpui::{
    Context, InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use serde_json::Value;

use super::SettingsWindow;
use crate::i18n::tr;
use crate::screenshot_tools::{self as tools, KeySlot, ToolSettings};

impl SettingsWindow {
    pub(super) fn render_annotate_page(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = ToolSettings::load();
        let inverse_help = if cfg!(target_os = "macos") {
            tr::screenshot_tools::settings::inverse_arrow_description()
        } else {
            tr::screenshot_tools::settings::inverse_arrow_description_alt()
        };
        let tools = vec![
            self.annotate_toggle(
                "annotate-inverse-arrow",
                tr::screenshot_tools::settings::inverse_arrow(),
                Some(inverse_help),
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
        ];
        let accessibility = vec![self.annotate_toggle(
            "annotate-color-names",
            tr::screenshot_tools::settings::show_color_names(),
            None,
            tools::keys::SHOW_COLOR_NAMES,
            settings.show_color_names,
            cx,
        )];
        // The reference's Annotate tab: Tools, Window (the editor's own
        // window options), then Accessibility.
        let mut sections = vec![
            self.section(
                tr::screenshot_tools::settings::tools(),
                None,
                None,
                vec![self.rows(tools).into_any_element()],
            )
            .into_any_element(),
        ];
        sections.extend(crate::screenshot_canvas::settings::section(self, cx));
        sections.extend([
            self.section(
                tr::screenshot_tools::settings::accessibility(),
                None,
                None,
                vec![self.rows(accessibility).into_any_element()],
            )
            .into_any_element(),
        ]);
        sections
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

    pub(crate) fn render_tool_keys_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let stored = tools::stored_tool_keys();
        let rows = KeySlot::ALL
            .into_iter()
            .map(|slot| {
                let key = tools::key_for(&stored, slot);
                self.setting_row(slot.label(), None, self.tool_key_field(slot, &key, cx))
            })
            .collect();
        self.section(
            tr::screenshot_tools::keys::title(),
            Some(tr::screenshot_tools::keys::description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
        .into_any_element()
    }

    fn tool_key_field(&self, slot: KeySlot, key: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let listening = self.tool_key_listening == Some(slot);
        let field = div()
            .id(SharedString::from(format!("tool-key-{}", slot.id())))
            .flex()
            .items_center()
            .justify_center()
            .h(px(30.))
            .min_w(px(132.))
            .px(px(5.))
            .rounded(px(8.))
            .border_1()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.shortcuts_cancel(cx);
                this.tool_key_listening = (this.tool_key_listening != Some(slot)).then_some(slot);
                this.focus_root(window, cx);
                cx.notify();
            }));
        if listening {
            return field
                .border_color(theme.settings_text())
                .bg(theme.settings_card_bg())
                .child(
                    div()
                        .px(px(4.))
                        .text_size(px(12.))
                        .text_color(theme.settings_muted())
                        .child(tr::settings::shortcuts::type_shortcut()),
                )
                .into_any_element();
        }
        field
            .border_color(theme.settings_border())
            .bg(theme.settings_fill())
            .hover(|style| style.bg(theme.settings_hover()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(20.))
                    .min_w(px(20.))
                    .px(px(5.))
                    .rounded(px(5.))
                    .bg(theme.settings_card_bg())
                    .border_1()
                    .border_color(theme.settings_border())
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.settings_text())
                    .child(key.to_uppercase()),
            )
            .into_any_element()
    }

    pub(super) fn tool_key_capture(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(slot) = self.tool_key_listening else {
            return false;
        };
        let modifiers = keystroke.modifiers;
        if keystroke.key == "escape" {
            self.tool_key_listening = None;
            cx.notify();
            return true;
        }
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.shift {
            return true;
        }
        let key = keystroke.key.to_lowercase();
        if !tools::bindable_key(&key) {
            return true;
        }
        let next = tools::rebind_key(&tools::stored_tool_keys(), slot, &key);
        crate::store::set_store_setting(
            tools::SECTION,
            tools::keys::TOOL_KEYS,
            Value::Object(next),
        );
        self.tool_key_listening = None;
        cx.notify();
        true
    }
}
