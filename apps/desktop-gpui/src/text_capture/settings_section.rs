//! Settings › General › Text Recognition: the language, and whether line
//! breaks and links are kept.

use gpui::{Context, IntoElement as _};
use serde_json::Value;

use super::{DETECT_LINKS_KEY, KEEP_LINE_BREAKS_KEY, LANGUAGE_KEY, Settings};
use crate::i18n::tr;
use crate::settings_window::{MenuKind, SettingsWindow};
use crate::ui;

impl SettingsWindow {
    /// `None` where Cap cannot recognise text, so the section is not shown.
    pub(crate) fn render_text_recognition(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !super::SUPPORTED {
            return None;
        }
        let settings = Settings::load();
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
                    ])
                    .into_any_element(),
                ],
            )
            .into_any_element(),
        )
    }

    /// Automatic first, then every language this machine reads.
    pub(crate) fn text_recognition_language_items(&self) -> Vec<ui::MenuItem> {
        let current = Settings::load().language;
        std::iter::once(ui::MenuItem::new(
            tr::text_capture::settings::automatic_language(),
            current.is_none(),
        ))
        .chain(super::language_codes().iter().map(|code| {
            ui::MenuItem::new(
                super::language_name(code),
                current.as_deref() == Some(code.as_str()),
            )
        }))
        .collect()
    }

    pub(crate) fn choose_text_recognition_language(&mut self, index: usize) {
        let value = match index.checked_sub(1) {
            None => Value::Null,
            Some(index) => match super::language_codes().get(index) {
                Some(code) => Value::String(code.clone()),
                None => return,
            },
        };
        super::save(LANGUAGE_KEY, value);
    }
}
