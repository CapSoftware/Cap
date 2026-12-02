//! Settings › Screenshots: the Output, Export, File name, Clipboard and Sounds
//! sections above the screenshot library. The settings themselves live in
//! [`crate::screenshot_output`].

use gpui::{
    AppContext as _, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, Render, SharedString, StatefulInteractiveElement as _,
    Styled, Window, div, px,
};
use serde_json::Value;

use super::{MenuKind, SettingsWindow};
use crate::i18n::tr;
use crate::screenshot_output::naming::Token;
use crate::screenshot_output::presets::BackgroundPreset;
use crate::screenshot_output::settings::{
    self as keys, ClipboardFormat, FileFormat, MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, OutputSettings,
    ShutterSound,
};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputMenu {
    FileFormat,
    BackgroundPreset,
    Clipboard,
    ShutterSound,
}

pub(crate) struct OutputPageState {
    pub(crate) settings: OutputSettings,
    template_input: Entity<ui::TextInputState>,
    start_input: Entity<ui::TextInputState>,
    quality_track: ui::SliderTrack,
    quality_dragging: bool,
    _subscriptions: [gpui::Subscription; 2],
}

impl OutputPageState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let settings = OutputSettings::load();
        let template_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_text(settings.file_name_template.clone(), cx);
            input
        });
        let start_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_text(settings.increment_start.to_string(), cx);
            input
        });
        let subscriptions = [
            cx.subscribe(&template_input, |this, input, event, cx| {
                if matches!(event, ui::TextInputEvent::Changed) {
                    let text = input.read(cx).text().to_string();
                    this.set_template(text, cx);
                }
            }),
            cx.subscribe(&start_input, |this, input, event, cx| match event {
                ui::TextInputEvent::Changed => {
                    let text = input.read(cx).text().trim().to_string();
                    if let Ok(start) = text.parse::<u64>() {
                        this.set_increment_start(start, cx);
                    }
                }
                ui::TextInputEvent::Blurred | ui::TextInputEvent::Confirmed => {
                    let stored = this.output.settings.increment_start.to_string();
                    input.update(cx, |input, cx| {
                        if input.text() != stored {
                            input.set_text(stored, cx);
                        }
                    });
                }
                _ => {}
            }),
        ];
        Self {
            settings,
            template_input,
            start_input,
            quality_track: Default::default(),
            quality_dragging: false,
            _subscriptions: subscriptions,
        }
    }
}

/// What a chip carries while it is dragged onto the name field.
#[derive(Clone, Copy)]
struct TokenDrag(Token);

struct TokenDragPreview {
    label: SharedString,
    bg: Hsla,
    text: Hsla,
}

impl Render for TokenDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        chip_body(self.label.clone(), self.bg, self.text)
    }
}

fn chip_body(label: SharedString, bg: Hsla, text: Hsla) -> gpui::Div {
    div()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(bg)
        .text_size(px(12.))
        .text_color(text)
        .child(label)
}

/// The token grid's two columns.
const TOKEN_COLUMNS: ([Token; 7], [Token; 6]) = (
    [
        Token::Year,
        Token::Month,
        Token::MonthName,
        Token::Day,
        Token::Weekday,
        Token::WindowTitle,
        Token::AppName,
    ],
    [
        Token::Hour,
        Token::Minutes,
        Token::Seconds,
        Token::AmPm,
        Token::Random,
        Token::Increment,
    ],
);

pub(crate) fn token_label(token: Token) -> &'static str {
    match token {
        Token::Year => tr::screenshot_output::token::year(),
        Token::Month => tr::screenshot_output::token::month(),
        Token::MonthName => tr::screenshot_output::token::month_name(),
        Token::Day => tr::screenshot_output::token::day(),
        Token::Weekday => tr::screenshot_output::token::weekday(),
        Token::Hour => tr::screenshot_output::token::hour(),
        Token::Minutes => tr::screenshot_output::token::minutes(),
        Token::Seconds => tr::screenshot_output::token::seconds(),
        Token::AmPm => tr::screenshot_output::token::am_pm(),
        Token::Random => tr::screenshot_output::token::random(),
        Token::WindowTitle => tr::screenshot_output::token::window_title(),
        Token::AppName => tr::screenshot_output::token::app_name(),
        Token::Increment => tr::screenshot_output::token::increment(),
    }
}

/// Inserts `code` over `selection` (byte offsets) in `text`, returning the new
/// text. A selection past the end or off a character boundary appends.
pub(crate) fn insert_code(text: &str, selection: std::ops::Range<usize>, code: &str) -> String {
    let valid = selection.start <= selection.end
        && selection.end <= text.len()
        && text.is_char_boundary(selection.start)
        && text.is_char_boundary(selection.end);
    let (start, end) = if valid {
        (selection.start, selection.end)
    } else {
        (text.len(), text.len())
    };
    format!("{}{code}{}", &text[..start], &text[end..])
}

fn quality_fraction(quality: u8) -> f32 {
    f32::from(quality - MIN_JPEG_QUALITY) / f32::from(MAX_JPEG_QUALITY - MIN_JPEG_QUALITY)
}

fn quality_at(fraction: f32) -> u8 {
    let span = f32::from(MAX_JPEG_QUALITY - MIN_JPEG_QUALITY);
    (f32::from(MIN_JPEG_QUALITY) + fraction.clamp(0., 1.) * span).round() as u8
}

impl SettingsWindow {
    fn write_output(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        if !keys::set(key, value) {
            tracing::warn!(key, "could not save a screenshot output setting");
        }
        self.output.settings = OutputSettings::load();
        cx.notify();
    }

    fn set_template(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() || text == self.output.settings.file_name_template {
            cx.notify();
            return;
        }
        self.write_output(keys::FILE_NAME_TEMPLATE, Value::from(text), cx);
    }

    fn set_increment_start(&mut self, start: u64, cx: &mut Context<Self>) {
        if start == self.output.settings.increment_start {
            return;
        }
        keys::set(keys::INCREMENT_NEXT, Value::from(start));
        self.write_output(keys::INCREMENT_START, Value::from(start), cx);
    }

    fn insert_token(&mut self, token: Token, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.output.template_input.clone();
        input.update(cx, |input, cx| {
            let next = insert_code(input.text(), input.selection(), token.code());
            input.set_text(next, cx);
            input.move_to_end(cx);
        });
        let text = input.read(cx).text().to_string();
        self.set_template(text, cx);
        let focus = input.read(cx).focus_handle();
        window.focus(&focus, cx);
    }

    fn restore_name_defaults(&mut self, cx: &mut Context<Self>) {
        let defaults = OutputSettings::default();
        keys::set(keys::REMOVE_ILLEGAL, Value::from(defaults.remove_illegal));
        keys::set(keys::USE_UTC, Value::from(defaults.use_utc));
        keys::set(keys::INCREMENT_START, Value::from(defaults.increment_start));
        keys::set(keys::INCREMENT_NEXT, Value::from(defaults.increment_start));
        self.write_output(
            keys::FILE_NAME_TEMPLATE,
            Value::from(defaults.file_name_template.clone()),
            cx,
        );
        self.output.template_input.update(cx, |input, cx| {
            input.set_text(defaults.file_name_template, cx)
        });
        self.output.start_input.update(cx, |input, cx| {
            input.set_text(defaults.increment_start.to_string(), cx)
        });
    }

    fn set_quality_from(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(fraction) = self
            .output
            .quality_track
            .get()
            .and_then(|track| ui::fraction_from_x(position.x, track))
        else {
            return;
        };
        let quality = quality_at(fraction);
        if quality != self.output.settings.jpeg_quality {
            self.output.settings.jpeg_quality = quality;
            cx.notify();
        }
    }

    pub(super) fn render_output_drag_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.output.quality_dragging {
            return None;
        }
        Some(
            ui::Slider::drag_layer(
                "output-quality-drag",
                cx.listener(|this, event: &gpui::MouseMoveEvent, _window, cx| {
                    this.set_quality_from(event.position, cx);
                }),
                cx.listener(|this, _, _window, cx| {
                    this.output.quality_dragging = false;
                    let quality = this.output.settings.jpeg_quality;
                    this.write_output(keys::JPEG_QUALITY, Value::from(quality), cx);
                }),
            )
            .into_any_element(),
        )
    }

    pub(super) fn output_menu_items(&self, menu: OutputMenu) -> Vec<ui::MenuItem> {
        let settings = &self.output.settings;
        match menu {
            OutputMenu::FileFormat => FileFormat::ALL
                .iter()
                .map(|format| ui::MenuItem::new(format.label(), *format == settings.file_format))
                .collect(),
            OutputMenu::Clipboard => ClipboardFormat::ALL
                .iter()
                .map(|format| {
                    ui::MenuItem::new(clipboard_label(*format), *format == settings.clipboard_format)
                })
                .collect(),
            OutputMenu::ShutterSound => ShutterSound::ALL
                .iter()
                .map(|sound| ui::MenuItem::new(shutter_label(*sound), *sound == settings.shutter_sound))
                .collect(),
            OutputMenu::BackgroundPreset => {
                let current = self.output.settings.background_preset.as_deref();
                std::iter::once(ui::MenuItem::new(
                    tr::screenshot_output::output::none(),
                    current.is_none(),
                ))
                .chain(BackgroundPreset::all().into_iter().map(|preset| {
                    ui::MenuItem::new(preset.label(), current == Some(preset.id().as_str()))
                }))
                .collect()
            }
        }
    }

    pub(super) fn output_choose(&mut self, menu: OutputMenu, index: usize, cx: &mut Context<Self>) {
        match menu {
            OutputMenu::FileFormat => {
                if let Some(format) = FileFormat::ALL.get(index) {
                    self.write_output(keys::FILE_FORMAT, Value::from(format.as_json()), cx);
                }
            }
            OutputMenu::Clipboard => {
                if let Some(format) = ClipboardFormat::ALL.get(index) {
                    self.write_output(keys::CLIPBOARD_FORMAT, Value::from(format.as_json()), cx);
                }
            }
            OutputMenu::ShutterSound => {
                if let Some(sound) = ShutterSound::ALL.get(index) {
                    self.write_output(keys::SHUTTER_SOUND, Value::from(sound.as_json()), cx);
                    // Picking a sound plays it, the way the system sound picker does.
                    crate::screenshot_output::shutter::play(*sound);
                }
            }
            OutputMenu::BackgroundPreset => {
                let value = match index.checked_sub(1) {
                    None => Value::Null,
                    Some(index) => match BackgroundPreset::all().get(index) {
                        Some(preset) => Value::from(preset.id()),
                        None => return,
                    },
                };
                self.write_output(keys::BACKGROUND_PRESET, value, cx);
            }
        }
    }

    /// The sections above the library on the Screenshots page.
    pub(super) fn render_screenshot_output(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut sections = vec![
            self.render_output_section(cx).into_any_element(),
            self.render_export_section(cx).into_any_element(),
            self.render_file_name_section(cx).into_any_element(),
        ];
        if ClipboardFormat::choosable() {
            sections.push(self.render_clipboard_section(cx).into_any_element());
        }
        sections.push(self.render_sounds_section(cx).into_any_element());
        sections
    }

    fn output_toggle(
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
            self.toggle(id, label, checked, cx, move |this, cx| {
                this.write_output(key, Value::from(!checked), cx);
            })
            .into_any_element(),
        )
    }

    fn render_output_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.output.settings;
        let format_control = self
            .select(
                "output-format",
                settings.file_format.label(),
                MenuKind::ScreenshotOutput(OutputMenu::FileFormat),
                cx,
            )
            .into_any_element();

        let mut rows = vec![self.setting_row(tr::screenshot_output::output::format(), None, format_control)];
        if settings.file_format.has_quality() {
            rows.push(self.render_quality_row(cx));
        }
        if crate::screenshot_output::encode::srgb_conversion_available() {
            rows.push(self.output_toggle(
                "output-srgb",
                tr::screenshot_output::output::srgb(),
                Some(tr::screenshot_output::output::srgb_description()),
                keys::CONVERT_TO_SRGB,
                settings.convert_to_srgb,
                cx,
            ));
        }
        rows.push(self.output_toggle(
            "output-scale",
            tr::screenshot_output::output::scale(),
            Some(tr::screenshot_output::output::scale_description()),
            keys::SCALE_RETINA_TO_1X,
            settings.scale_retina_to_1x,
            cx,
        ));
        rows.push(self.output_toggle(
            "output-border",
            tr::screenshot_output::output::border(),
            None,
            keys::ADD_BORDER,
            settings.add_border,
            cx,
        ));
        let preset_label: SharedString = settings
            .background_preset
            .as_deref()
            .and_then(BackgroundPreset::from_id)
            .map(|preset| preset.label().into())
            .unwrap_or_else(|| tr::screenshot_output::output::none().into());
        rows.push(self.setting_row(
            tr::screenshot_output::output::background(),
            Some(tr::screenshot_output::output::background_description()),
            self.select(
                "output-background-preset",
                preset_label,
                MenuKind::ScreenshotOutput(OutputMenu::BackgroundPreset),
                cx,
            )
            .into_any_element(),
        ));

        self.section(
            tr::screenshot_output::output::title(),
            Some(tr::screenshot_output::output::description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
    }

    fn render_quality_row(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let quality = self.output.settings.jpeg_quality;
        let slider = ui::Slider::new(
            "output-quality-slider",
            quality_fraction(quality),
            self.output.quality_track.clone(),
        )
        .flex()
        .track(px(5.), theme.settings_fill())
        .fill(Hsla::from(theme.blue_9))
        .thumb(
            px(16.),
            if theme.is_dark() {
                Hsla::from(theme.gray_12)
            } else {
                Hsla::from(theme.gray_1)
            },
            Some(theme.settings_border()),
        )
        .thumb_top(px(-6.))
        .on_drag_start(cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
            this.output.quality_dragging = true;
            this.set_quality_from(event.position, cx);
        }));

        self.setting_row(
            tr::screenshot_output::output::quality(),
            None,
            div()
                .id("output-quality")
                .tab_index(0)
                .aria_label(tr::screenshot_output::output::quality())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .w(px(220.))
                .child(slider)
                .child(
                    div()
                        .w(px(40.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_size(px(12.))
                        .text_color(theme.settings_muted())
                        .child(tr::screenshot_output::output::quality_value(quality)),
                )
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    let step: i16 = if event.keystroke.modifiers.shift { 10 } else { 1 };
                    let delta = match event.keystroke.key.as_str() {
                        "left" | "down" => -step,
                        "right" | "up" => step,
                        _ => return,
                    };
                    let next = (i16::from(this.output.settings.jpeg_quality) + delta).clamp(
                        i16::from(MIN_JPEG_QUALITY),
                        i16::from(MAX_JPEG_QUALITY),
                    ) as u8;
                    this.write_output(keys::JPEG_QUALITY, Value::from(next), cx);
                }))
                .into_any_element(),
        )
    }

    fn render_export_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let settings = &self.output.settings;
        let shown: SharedString = match &settings.export_path {
            Some(path) => path.clone().into(),
            None => tr::screenshot_output::export::desktop().into(),
        };

        let mut actions = div().flex().flex_row().items_center().gap(px(8.));
        if settings.export_path.is_some() {
            actions = actions.child(self.button(
                "output-export-reset",
                (ui::ButtonVariant::Gray, None),
                tr::common::reset_to_default(),
                false,
                cx,
                |this, _window, cx| this.write_output(keys::EXPORT_PATH, Value::Null, cx),
            ));
        }
        actions = actions.child(self.button(
            "output-export-choose",
            (ui::ButtonVariant::Gray, None),
            tr::screenshot_output::export::choose(),
            false,
            cx,
            |_, window, cx| {
                let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: None,
                });
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = paths.await else {
                        return;
                    };
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    this.update(cx, |this, cx| {
                        let path = path.to_string_lossy().to_string();
                        this.write_output(keys::EXPORT_PATH, Value::from(path), cx);
                    })
                    .ok();
                })
                .detach();
            },
        ));

        let location = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .min_w_0()
            .child(
                div()
                    .id("output-export-path")
                    .max_w(px(260.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.settings_muted())
                    .child(shown),
            )
            .child(actions);

        self.section(
            tr::screenshot_output::export::title(),
            Some(tr::screenshot_output::export::description()),
            None,
            vec![
                self.rows(vec![self.setting_row(
                    tr::screenshot_output::export::location(),
                    None,
                    location.into_any_element(),
                )])
                .into_any_element(),
            ],
        )
    }

    fn render_file_name_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let settings = &self.output.settings;
        // Label and code chip per token, in two columns: the date first,
        // then the time and the rest.
        let chip_bg = Hsla {
            a: 0.16,
            ..Hsla::from(theme.blue_9)
        };
        let chip_text = theme.settings_text();
        let token_row = |token: Token, cx: &mut Context<Self>| {
            let code: SharedString = token.code().into();
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.settings_muted())
                        .child(token_label(token)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("output-token-{}", token.code())))
                        .cursor_grab()
                        .child(
                            chip_body(code.clone(), chip_bg, chip_text)
                                .min_w(px(44.))
                                .flex()
                                .justify_center()
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .hover(|style| style.border_color(Hsla::from(theme.blue_9))),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert_token(token, window, cx);
                        }))
                        .on_drag(TokenDrag(token), move |_, _, _, cx| {
                            cx.new(|_| TokenDragPreview {
                                label: code.clone(),
                                bg: Hsla::from(theme.blue_9),
                                text: Hsla::from(gpui::white()),
                            })
                        }),
                )
        };
        let column = |tokens: &[Token], cx: &mut Context<Self>| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(8.))
                .children(tokens.iter().map(|token| token_row(*token, cx)).collect::<Vec<_>>())
        };
        let chips = div()
            .flex()
            .flex_row()
            .gap(px(32.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(theme.settings_fill())
            .child(column(&TOKEN_COLUMNS.0, cx))
            .child(column(&TOKEN_COLUMNS.1, cx));

        let field = div()
            .id("output-template-drop")
            .w_full()
            .rounded(px(8.))
            .drag_over::<TokenDrag>(move |style, _, _, _| {
                style.bg(Hsla {
                    a: 0.12,
                    ..Hsla::from(theme.blue_9)
                })
            })
            .on_drop(cx.listener(|this, drag: &TokenDrag, window, cx| {
                this.insert_token(drag.0, window, cx);
            }))
            .child(ui::TextInput::settings(
                &theme,
                "output-template",
                &self.output.template_input,
            ));

        let preview = div()
            .text_size(px(12.))
            .text_color(theme.settings_muted())
            .child(tr::screenshot_output::file_name::preview(crate::screenshot_output::preview_name(settings)));

        let editor = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.settings_text())
                            .child(tr::screenshot_output::file_name::format()),
                    )
                    .child(self.button(
                        "output-name-restore",
                        (ui::ButtonVariant::Gray, None),
                        tr::screenshot_output::file_name::restore(),
                        false,
                        cx,
                        |this, _window, cx| this.restore_name_defaults(cx),
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.settings_muted())
                    .child(tr::screenshot_output::file_name::hint()),
            )
            .child(field)
            .child(chips)
            .child(preview);

        let start = div()
            .w(px(88.))
            .child(ui::TextInput::settings(
                &theme,
                "output-increment-start",
                &self.output.start_input,
            ))
            .into_any_element();

        let rows = vec![
            editor.into_any_element(),
            self.output_toggle(
                "output-remove-illegal",
                tr::screenshot_output::file_name::remove_illegal(),
                None,
                keys::REMOVE_ILLEGAL,
                settings.remove_illegal,
                cx,
            ),
            self.output_toggle(
                "output-use-utc",
                tr::screenshot_output::file_name::use_utc(),
                None,
                keys::USE_UTC,
                settings.use_utc,
                cx,
            ),
            self.setting_row(tr::screenshot_output::file_name::start_number(), Some(tr::screenshot_output::file_name::start_number_description()), start),
            self.output_toggle(
                "output-retina-suffix",
                tr::screenshot_output::file_name::retina_suffix(),
                Some(tr::screenshot_output::file_name::retina_suffix_description()),
                keys::RETINA_SUFFIX,
                settings.retina_suffix,
                cx,
            ),
            self.output_toggle(
                "output-ask-name",
                tr::screenshot_output::file_name::ask(),
                Some(tr::screenshot_output::file_name::ask_description()),
                keys::ASK_FOR_NAME,
                settings.ask_for_name,
                cx,
            ),
        ];

        self.section(
            tr::screenshot_output::file_name::title(),
            Some(tr::screenshot_output::file_name::description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
    }

    fn render_clipboard_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let control = self
            .select(
                "output-clipboard",
                clipboard_label(self.output.settings.clipboard_format),
                MenuKind::ScreenshotOutput(OutputMenu::Clipboard),
                cx,
            )
            .into_any_element();
        self.section(
            tr::screenshot_output::clipboard::title(),
            Some(tr::screenshot_output::clipboard::description()),
            None,
            vec![
                self.rows(vec![self.setting_row(
                    tr::screenshot_output::clipboard::label(),
                    None,
                    control,
                )])
                .into_any_element(),
            ],
        )
    }

    fn render_sounds_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.output.settings;
        let shutter = self
            .select(
                "output-shutter",
                shutter_label(settings.shutter_sound),
                MenuKind::ScreenshotOutput(OutputMenu::ShutterSound),
                cx,
            )
            .into_any_element();
        let rows = vec![
            self.output_toggle(
                "output-play-sounds",
                tr::screenshot_output::sounds::play(),
                Some(tr::screenshot_output::sounds::play_description()),
                keys::PLAY_SOUNDS,
                settings.play_sounds,
                cx,
            ),
            self.setting_row(tr::screenshot_output::sounds::shutter(), None, shutter),
        ];
        self.section(
            tr::screenshot_output::sounds::title(),
            None,
            None,
            vec![self.rows(rows).into_any_element()],
        )
    }
}

fn clipboard_label(format: ClipboardFormat) -> &'static str {
    match format {
        ClipboardFormat::FileAndImage => tr::screenshot_output::clipboard::file_and_image(),
        ClipboardFormat::Image => tr::screenshot_output::clipboard::image(),
        ClipboardFormat::File => tr::screenshot_output::clipboard::file(),
    }
}

fn shutter_label(sound: ShutterSound) -> &'static str {
    match sound {
        ShutterSound::SystemDefault => tr::screenshot_output::sounds::system_default(),
        ShutterSound::Classic => tr::screenshot_output::sounds::classic(),
        ShutterSound::Pop => tr::screenshot_output::sounds::pop(),
        ShutterSound::Subtle => tr::screenshot_output::sounds::subtle(),
        ShutterSound::EightBit => tr::screenshot_output::sounds::eight_bit(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_insert_at_the_cursor_or_over_the_selection() {
        assert_eq!(insert_code("Cap ", 4..4, "%y"), "Cap %y");
        assert_eq!(insert_code("Cap  at", 4..4, "%d"), "Cap %d at");
        assert_eq!(insert_code("Cap XX", 4..6, "%H"), "Cap %H");
        assert_eq!(insert_code("Cap", 9..9, "%i"), "Cap%i");
        assert_eq!(insert_code("é", 1..1, "%i"), "é%i");
    }

    #[test]
    fn quality_slider_maps_both_ends() {
        assert_eq!(quality_at(0.), MIN_JPEG_QUALITY);
        assert_eq!(quality_at(1.), MAX_JPEG_QUALITY);
        assert_eq!(quality_at(2.), MAX_JPEG_QUALITY);
        for quality in [MIN_JPEG_QUALITY, 50, 90, MAX_JPEG_QUALITY] {
            assert_eq!(quality_at(quality_fraction(quality)), quality);
        }
    }

    #[test]
    fn the_grid_shows_every_token_once() {
        let mut shown: Vec<Token> = TOKEN_COLUMNS.0.iter().chain(&TOKEN_COLUMNS.1).copied().collect();
        assert_eq!(shown.len(), Token::ALL.len());
        shown.dedup();
        for token in Token::ALL {
            assert!(shown.contains(&token), "{token:?}");
        }
    }

    #[test]
    fn every_token_has_a_label() {
        for token in Token::ALL {
            assert!(!token_label(token).is_empty());
            assert!(crate::screenshot_output::naming::uses_token(
                token.code(),
                token
            ));
        }
    }
}
