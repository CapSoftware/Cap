use gpui::{Context, IntoElement as _};
use serde_json::Value;

use super::{DETECT_LINKS_KEY, KEEP_LINE_BREAKS_KEY, LANGUAGE_KEY, NEVER_OPEN_LINKS_KEY, Settings};
use crate::i18n::tr;
use crate::settings_window::{MenuKind, SettingsWindow};
use crate::ui;

impl SettingsWindow {
    pub(crate) fn render_text_recognition(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !super::SUPPORTED {
            return None;
        }
        let settings = Settings::load();
        let ask_before_opening = !super::never_open_links();
        let language = match &settings.language {
            Some(code) => super::language_name(code),
            None => tr::text_capture::settings::automatic_language().to_string(),
        };
        Some(
            self.section(
                tr::text_capture::settings::title(),
                Some(tr::text_capture::settings::description()),
                None,
                vec![
                    self.rows(vec![
                        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                        self.setting_row(
                            tr::text_capture::settings::reader(),
                            Some(tr::text_capture::settings::reader_description()),
                            self.button(
                                "text-reader",
                                (ui::ButtonVariant::Gray, None),
                                tr::text_capture::settings::manage_reader(),
                                false,
                                cx,
                                |_, _, cx| super::download::manage(cx),
                            ).into_any_element(),
                        ),
                        self.setting_row(
                            tr::text_capture::settings::language(),
                            None,
                            self.select(
                                "text-recognition-language",
                                language,
                                MenuKind::TextRecognitionLanguage,
                                cx,
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::text_capture::settings::keep_line_breaks(),
                            Some(tr::text_capture::settings::keep_line_breaks_description()),
                            self.toggle(
                                "text-recognition-line-breaks",
                                tr::text_capture::settings::keep_line_breaks(),
                                settings.keep_line_breaks,
                                cx,
                                |_, cx| {
                                    let keep = Settings::load().keep_line_breaks;
                                    super::save(KEEP_LINE_BREAKS_KEY, Value::Bool(!keep));
                                    cx.notify();
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::text_capture::settings::detect_links(),
                            Some(tr::text_capture::settings::detect_links_description()),
                            self.toggle(
                                "text-recognition-links",
                                tr::text_capture::settings::detect_links(),
                                settings.detect_links,
                                cx,
                                |_, cx| {
                                    let detect = Settings::load().detect_links;
                                    super::save(DETECT_LINKS_KEY, Value::Bool(!detect));
                                    cx.notify();
                                },
                            )
                            .into_any_element(),
                        ),
                    ]
                    .into_iter()
                    .chain(super::READS_CODES.then(|| {
                        self.setting_row(
                            tr::text_capture::settings::ask_before_opening_links(),
                            Some(tr::text_capture::settings::ask_before_opening_links_description()),
                            self.toggle(
                                "text-recognition-ask-before-opening",
                                tr::text_capture::settings::ask_before_opening_links(),
                                ask_before_opening,
                                cx,
                                |_, cx| {
                                    let never = super::never_open_links();
                                    super::save(NEVER_OPEN_LINKS_KEY, Value::Bool(!never));
                                    cx.notify();
                                },
                            )
                            .into_any_element(),
                        )
                    }))
                    .collect())
                    .into_any_element(),
                ],
            )
            .into_any_element(),
        )
    }

    pub(crate) fn text_recognition_language_items(&self) -> Vec<ui::MenuItem> {
        let current = Settings::load().language;
        std::iter::once(ui::MenuItem::new(
            tr::text_capture::settings::automatic_language(),
            current.is_none(),
        ))
        .chain(super::language_options().into_iter().map(|(code, name)| {
            let selected = current.as_deref() == Some(code.as_str());
            ui::MenuItem::new(name, selected)
        }))
        .collect()
    }

    pub(crate) fn choose_text_recognition_language(&mut self, index: usize) {
        let value = match index.checked_sub(1) {
            None => Value::Null,
            Some(index) => match super::language_options().into_iter().nth(index) {
                Some((code, _)) => Value::String(code),
                None => return,
            },
        };
        super::save(LANGUAGE_KEY, value);
    }
}
