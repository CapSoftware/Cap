//! Settings › Screenshots: the Files and Sounds sections above the screenshot
//! library. The settings themselves live in [`crate::screenshot_output`].

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use serde_json::Value;

use super::{MenuKind, SettingsWindow};
use crate::i18n::tr;
use crate::screenshot_output::naming::{self, Token};
use crate::screenshot_output::presets;
use crate::screenshot_output::template_edit::{Piece, TemplateEdit, pieces};
use crate::screenshot_output::settings::{
    self as keys, ClipboardFormat, FileFormat, MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, OutputSettings,
    ShutterSound,
};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputMenu {
    BackgroundPreset,
    Clipboard,
    ShutterSound,
}

pub(crate) struct OutputPageState {
    pub(crate) settings: OutputSettings,
    /// The file name sheet while it is open: a draft that only reaches the
    /// store on OK.
    sheet: Option<NameSheet>,
    field_focus: FocusHandle,
    start_input: Entity<ui::TextInputState>,
    quality_track: ui::SliderTrack,
    quality_dragging: bool,
    /// Where a chip dragged over the field would land: the gap nearest the
    /// pointer, as a byte offset.
    drop_at: Option<usize>,
    /// When the caret last became solid; the blink phase counts from here.
    caret_origin: std::time::Instant,
    blink: Option<gpui::Task<()>>,
    /// When the sheet was asked to open; its fade-in counts from here.
    sheet_opened: std::time::Instant,
    /// Reduce Motion was on as the sheet opened: it appears settled.
    sheet_still: bool,
    fade: Option<gpui::Task<()>>,
    /// More options under Files is open. Folded each time Settings opens.
    more_open: bool,
    _subscriptions: [gpui::Subscription; 1],
}

struct NameSheet {
    edit: TemplateEdit,
    remove_illegal: bool,
    use_utc: bool,
    start: u64,
    start_changed: bool,
    marked: Option<std::ops::Range<usize>>,
}

impl NameSheet {
    fn from_settings(settings: &OutputSettings) -> Self {
        Self {
            edit: TemplateEdit {
                text: settings.file_name_template.clone(),
                caret: 0,
            },
            remove_illegal: settings.remove_illegal,
            use_utc: settings.use_utc,
            start: settings.increment_start,
            start_changed: false,
            marked: None,
        }
    }

    fn preview_settings(&self, stored: &OutputSettings) -> OutputSettings {
        OutputSettings {
            file_name_template: self.edit.text.clone(),
            remove_illegal: self.remove_illegal,
            use_utc: self.use_utc,
            increment_next: if self.start_changed {
                self.start
            } else {
                stored.increment_next
            },
            ..stored.clone()
        }
    }
}

impl OutputPageState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let settings = OutputSettings::load();
        let start_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_text(settings.increment_start.to_string(), cx);
            input
        });
        let subscriptions = [cx.subscribe(&start_input, |this, input, event, cx| {
            if !matches!(event, ui::TextInputEvent::Changed) {
                return;
            }
            let text = input.read(cx).text().trim().to_string();
            if let (Some(sheet), Ok(start)) = (this.output.sheet.as_mut(), text.parse::<u64>())
                && start != sheet.start
            {
                sheet.start = start;
                sheet.start_changed = true;
                cx.notify();
            }
        })];
        // `CAP_GPUI_AUTO_NAME_SHEET=1`: open the file name sheet the way
        // Customize does, for the screenshot harness that cannot click.
        #[cfg(debug_assertions)]
        if std::env::var("CAP_GPUI_AUTO_NAME_SHEET").is_ok_and(|value| value == "1") {
            cx.defer_in(window, |this, window, cx| this.open_name_sheet(window, cx));
        }
        Self {
            settings,
            sheet: None,
            field_focus: cx.focus_handle(),
            start_input,
            quality_track: Default::default(),
            quality_dragging: false,
            drop_at: None,
            caret_origin: std::time::Instant::now(),
            blink: None,
            sheet_opened: std::time::Instant::now(),
            sheet_still: false,
            fade: None,
            more_open: false,
            _subscriptions: subscriptions,
        }
    }

    /// How far into its entrance the sheet is.
    fn sheet_elapsed(&self) -> std::time::Duration {
        if self.sheet_still {
            std::time::Duration::MAX
        } else {
            self.sheet_opened.elapsed()
        }
    }
}

#[derive(Clone)]
struct TokenDrag {
    token: Token,
    from: Option<std::ops::Range<usize>>,
}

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
        .h(px(15.))
        .px(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(2.))
        .bg(bg)
        .text_size(px(12.))
        .line_height(px(15.))
        .text_color(text)
        .child(label)
}

fn chip_fill(theme: &crate::theme::Theme) -> Hsla {
    if theme.is_dark() {
        Hsla {
            a: 0.31,
            ..Hsla::from(gpui::rgb(0x4d8cef))
        }
    } else {
        Hsla {
            a: 0.18,
            ..Hsla::from(theme.blue_9)
        }
    }
}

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

/// One leg of the sheet's entrance, timed from when it opens.
struct SheetTween {
    delay_ms: u64,
    duration_ms: u64,
    ease: (f32, f32, f32, f32),
}

impl SheetTween {
    fn progress(&self, since_open: std::time::Duration) -> f32 {
        let delay = std::time::Duration::from_millis(self.delay_ms);
        let Some(running) = since_open.checked_sub(delay) else {
            return 0.;
        };
        let t = running.as_secs_f32() / (self.duration_ms as f32 / 1000.);
        if t >= 1. {
            return 1.;
        }
        let (x1, y1, x2, y2) = self.ease;
        cubic_bezier(x1, y1, x2, y2, t).clamp(0., 1.)
    }

    fn end_ms(&self) -> u64 {
        self.delay_ms + self.duration_ms
    }
}

/// The sheet fades in while it slides down from under the title bar, like a
/// system sheet. Fitted per frame against the reference's `sheet.mov` (retake
/// 7, SET-FN-026): opacity on `ease` from ~166 ms after mouse-down over
/// ~302 ms, and 32.5 pt of travel on `ease-in-out` from ~178 ms over ~278 ms.
/// The delays cover what Cap's click path does not already take.
const SHEET_FADE: SheetTween = SheetTween {
    delay_ms: 42,
    duration_ms: 300,
    ease: (0.25, 0.1, 0.25, 1.0),
};
const SHEET_SLIDE: SheetTween = SheetTween {
    delay_ms: 32,
    duration_ms: 280,
    ease: (0.42, 0.0, 0.58, 1.0),
};
const SHEET_SLIDE_PT: f32 = 32.5;

fn sheet_opacity(since_open: std::time::Duration) -> f32 {
    SHEET_FADE.progress(since_open)
}

/// How far above its resting place the sheet still is.
fn sheet_lift(since_open: std::time::Duration) -> f32 {
    SHEET_SLIDE_PT * (1. - SHEET_SLIDE.progress(since_open))
}

fn bezier(a: f32, b: f32, s: f32) -> f32 {
    let inv = 1. - s;
    3. * inv * inv * s * a + 3. * inv * s * s * b + s * s * s
}

/// CSS `cubic-bezier`: solve x(s) = t by bisection, then return y(s).
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    let (mut low, mut high) = (0f32, 1f32);
    let mut s = t;
    for _ in 0..32 {
        let x = bezier(x1, x2, s);
        if (x - t).abs() < 1e-5 {
            break;
        }
        if x < t {
            low = s;
        } else {
            high = s;
        }
        s = (low + high) / 2.;
    }
    bezier(y1, y2, s)
}

/// The system text caret: 600 ms on, 400 ms off (MOTION-SPEC row 118).
const CARET_ON_MS: u128 = 600;
const CARET_PERIOD_MS: u128 = 1000;

fn caret_visible(since_edit: std::time::Duration) -> bool {
    since_edit.as_millis() % CARET_PERIOD_MS < CARET_ON_MS
}

fn until_caret_flips(since_edit: std::time::Duration) -> std::time::Duration {
    let phase = since_edit.as_millis() % CARET_PERIOD_MS;
    let left = if phase < CARET_ON_MS {
        CARET_ON_MS - phase
    } else {
        CARET_PERIOD_MS - phase
    };
    std::time::Duration::from_millis(left as u64)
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

    fn open_name_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = NameSheet::from_settings(&self.output.settings);
        let start = sheet.start.to_string();
        self.output.sheet = Some(sheet);
        self.output
            .start_input
            .update(cx, |input, cx| input.set_text(start, cx));
        window.focus(&self.output.field_focus, cx);
        self.start_caret_blink(cx);
        self.start_sheet_fade(cx);
        cx.notify();
    }

    /// Repaints every few milliseconds until the sheet's fade-in settles.
    fn start_sheet_fade(&mut self, cx: &mut Context<Self>) {
        self.output.sheet_opened = std::time::Instant::now();
        self.output.sheet_still = cx.reduce_motion();
        if self.output.sheet_still {
            self.output.fade = None;
            return;
        }
        let end =
            std::time::Duration::from_millis(SHEET_FADE.end_ms().max(SHEET_SLIDE.end_ms()) + 20);
        self.output.fade = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(8))
                    .await;
                let Ok(done) = this.update(cx, |this, cx| {
                    cx.notify();
                    this.output.sheet.is_none() || this.output.sheet_opened.elapsed() >= end
                }) else {
                    break;
                };
                if done {
                    break;
                }
            }
        }));
    }

    fn close_name_sheet(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(sheet) = self.output.sheet.take() else {
            return;
        };
        self.output.blink = None;
        self.output.fade = None;
        if commit {
            let template = if sheet.edit.text.trim().is_empty() {
                naming::DEFAULT_TEMPLATE.to_string()
            } else {
                sheet.edit.text
            };
            keys::set(keys::REMOVE_ILLEGAL, Value::from(sheet.remove_illegal));
            keys::set(keys::USE_UTC, Value::from(sheet.use_utc));
            if sheet.start_changed {
                keys::set(keys::INCREMENT_START, Value::from(sheet.start));
                keys::set(keys::INCREMENT_NEXT, Value::from(sheet.start));
            }
            self.write_output(keys::FILE_NAME_TEMPLATE, Value::from(template), cx);
        }
        cx.notify();
    }

    fn sheet_edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut NameSheet)) {
        if let Some(sheet) = self.output.sheet.as_mut() {
            change(sheet);
            self.output.caret_origin = std::time::Instant::now();
            cx.notify();
        }
    }

    /// Repaints at each caret flip while the sheet is open.
    fn start_caret_blink(&mut self, cx: &mut Context<Self>) {
        self.output.caret_origin = std::time::Instant::now();
        self.output.blink = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(wait)) = this.update(cx, |this, _| {
                    this.output
                        .sheet
                        .is_some()
                        .then(|| until_caret_flips(this.output.caret_origin.elapsed()))
                }) else {
                    break;
                };
                cx.background_executor().timer(wait).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    fn restore_name_defaults(&mut self, cx: &mut Context<Self>) {
        let defaults = OutputSettings::default();
        self.sheet_edit(cx, |sheet| {
            sheet.edit = TemplateEdit::new(defaults.file_name_template.clone());
            sheet.remove_illegal = defaults.remove_illegal;
            sheet.use_utc = defaults.use_utc;
            sheet.start = defaults.increment_start;
            sheet.start_changed = true;
        });
        self.output.start_input.update(cx, |input, cx| {
            input.set_text(defaults.increment_start.to_string(), cx)
        });
    }

    /// The keys the field handles itself because they act on whole tokens.
    /// Text, including composed text and dictation, comes in through the
    /// input handler below instead.
    fn name_field_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.platform || keystroke.modifiers.control;
        let composing = self
            .output
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.marked.is_some());
        if composing {
            return false;
        }
        match keystroke.key.as_str() {
            "enter" => self.close_name_sheet(true, cx),
            "escape" => self.close_name_sheet(false, cx),
            "backspace" => self.sheet_edit(cx, |sheet| sheet.edit.backspace()),
            "delete" => self.sheet_edit(cx, |sheet| sheet.edit.delete_forward()),
            "left" => self.sheet_edit(cx, |sheet| sheet.edit.left()),
            "right" => self.sheet_edit(cx, |sheet| sheet.edit.right()),
            "home" | "up" => self.sheet_edit(cx, |sheet| sheet.edit.home()),
            "end" | "down" => self.sheet_edit(cx, |sheet| sheet.edit.end()),
            "v" if command => {
                let pasted = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .map(|text| single_line(&text));
                if let Some(text) = pasted {
                    self.sheet_edit(cx, |sheet| sheet.edit.insert(&text));
                }
            }
            _ => return false,
        }
        true
    }

    fn drop_token(&mut self, drag: &TokenDrag, at: usize, cx: &mut Context<Self>) {
        let at = self.output.drop_at.take().unwrap_or(at);
        let drag = drag.clone();
        self.sheet_edit(cx, |sheet| match drag.from {
            Some(from) => sheet.edit.move_token(from, at),
            None => sheet.edit.insert_token_at(drag.token, at),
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

    pub(super) fn render_output_overlays(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut overlays = Vec::new();
        if let Some(sheet) = self.output.sheet.as_ref() {
            overlays.push(self.render_name_sheet(sheet, cx));
        }
        if !self.output.quality_dragging {
            return overlays;
        }
        overlays.push(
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
        );
        overlays
    }

    pub(super) fn output_menu_items(&self, menu: OutputMenu) -> Vec<ui::MenuItem> {
        let settings = &self.output.settings;
        match menu {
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
                let saved = presets::saved_presets();
                let current = self
                    .output
                    .settings
                    .background_preset
                    .as_deref()
                    .and_then(|id| presets::resolve(id, &saved))
                    .map(|chosen| chosen.id());
                presets::menu_choices(&saved)
                    .into_iter()
                    .map(|choice| match choice {
                        None => ui::MenuItem::new(
                            tr::screenshot_output::output::none(),
                            current.is_none(),
                        ),
                        Some(chosen) => {
                            let checked = current.as_deref() == Some(chosen.id().as_str());
                            ui::MenuItem::new(chosen.label(), checked)
                        }
                    })
                    .collect()
            }
        }
    }

    pub(super) fn output_choose(&mut self, menu: OutputMenu, index: usize, cx: &mut Context<Self>) {
        match menu {
            OutputMenu::Clipboard => {
                if let Some(format) = ClipboardFormat::ALL.get(index) {
                    self.write_output(keys::CLIPBOARD_FORMAT, Value::from(format.as_json()), cx);
                }
            }
            OutputMenu::ShutterSound => {
                if let Some(sound) = ShutterSound::ALL.get(index) {
                    self.write_output(keys::SHUTTER_SOUND, Value::from(sound.as_json()), cx);
                    crate::screenshot_output::shutter::play(*sound);
                }
            }
            OutputMenu::BackgroundPreset => {
                let value = match presets::menu_choices(&presets::saved_presets()).get(index) {
                    Some(None) => Value::Null,
                    Some(Some(chosen)) => Value::from(chosen.id()),
                    None => return,
                };
                self.write_output(keys::BACKGROUND_PRESET, value, cx);
            }
        }
    }

    pub(super) fn render_screenshot_output(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        vec![
            self.render_files_section(cx).into_any_element(),
            self.render_sounds_section(cx).into_any_element(),
        ]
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

    /// Files: where Save puts a screenshot, what it is called and its format
    /// come first. The settings people rarely change fold under More options.
    fn render_files_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.output.settings;
        let mut rows = vec![
            self.save_to_row(cx),
            self.file_name_row(cx),
            self.output_toggle(
                "output-ask-name",
                tr::screenshot_output::file_name::ask(),
                None,
                keys::ASK_FOR_NAME,
                settings.ask_for_name,
                cx,
            ),
        ];
        rows.extend(self.format_rows(cx));
        rows.push(self.background_row(cx));

        let mut children = vec![
            self.rows(rows).into_any_element(),
            self.more_options_toggle(cx),
        ];
        if self.output.more_open {
            children.push(self.rows(self.more_option_rows(cx)).into_any_element());
        }
        self.section(tr::screenshot_output::output::title(), None, None, children)
    }

    fn save_to_row(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let settings = &self.output.settings;
        let folder: SharedString = match &settings.export_path {
            Some(path) => std::path::Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone())
                .into(),
            None => tr::screenshot_output::export::desktop().into(),
        };
        let full_path: SharedString = settings.export_dir().display().to_string().into();

        let choose = self.button(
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
        );

        let location = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .min_w_0()
            .child(
                div()
                    .id("output-export-folder")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .max_w(px(220.))
                    .child(
                        svg()
                            .path("icons/folder.svg")
                            .size(px(14.))
                            .flex_shrink_0()
                            .text_color(Hsla::from(theme.blue_9)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.settings_muted())
                            .child(folder),
                    )
                    .tooltip(move |_, cx| {
                        ui::Tooltip::new(&theme, full_path.clone())
                            .style(ui::TooltipStyle::Light)
                            .view(cx)
                    }),
            )
            .child(choose);

        self.setting_row(
            tr::screenshot_output::export::location(),
            Some(tr::screenshot_output::export::description()),
            location.into_any_element(),
        )
    }

    /// The name the next screenshot gets, and Customize… for its parts.
    fn file_name_row(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let settings = &self.output.settings;
        let preview: SharedString = format!(
            "{}.{}",
            crate::screenshot_output::preview_stem(settings),
            settings.file_format.extension()
        )
        .into();
        let customize = self.button(
            "output-name-customize",
            (ui::ButtonVariant::Gray, None),
            tr::screenshot_output::file_name::customize(),
            false,
            cx,
            |this, window, cx| this.open_name_sheet(window, cx),
        );
        self.setting_row(
            tr::screenshot_output::file_name::format(),
            None,
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .child(
                    div()
                        .id("output-name-preview")
                        .max_w(px(220.))
                        .truncate()
                        .text_size(px(13.))
                        .text_color(self.theme.settings_muted())
                        .child(preview),
                )
                .child(customize)
                .into_any_element(),
        )
    }

    /// Format as one segmented control, every choice in view; Quality follows
    /// when the format has one.
    fn format_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = &self.output.settings;
        let options = FileFormat::ALL
            .iter()
            .map(|format| ui::SegmentOption::new(format.label(), *format == settings.file_format))
            .collect();
        let format_control = self
            .segmented_raw("output-format", options, cx, |this, index, cx| {
                if let Some(format) = FileFormat::ALL.get(index) {
                    this.write_output(keys::FILE_FORMAT, Value::from(format.as_json()), cx);
                }
            })
            .tab_stops()
            .into_any_element();
        let mut rows = vec![self.setting_row(
            tr::screenshot_output::output::format(),
            None,
            format_control,
        )];
        if settings.file_format.has_quality() {
            rows.push(self.render_quality_row(cx));
        }
        rows
    }

    fn background_row(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let preset_label: SharedString = self
            .output
            .settings
            .background_preset
            .as_deref()
            .and_then(|id| presets::resolve(id, &presets::saved_presets()))
            .map(|chosen| chosen.label().into())
            .unwrap_or_else(|| tr::screenshot_output::output::none().into());
        self.setting_row(
            tr::screenshot_output::output::background(),
            Some(tr::screenshot_output::output::background_description()),
            self.select(
                "output-background-preset",
                preset_label,
                MenuKind::ScreenshotOutput(OutputMenu::BackgroundPreset),
                cx,
            )
            .into_any_element(),
        )
    }

    /// The More options line under the Files rows: a chevron and its label,
    /// opening the rows below it in place.
    fn more_options_toggle(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let open = self.output.more_open;
        div()
            .id("output-more-options")
            .tab_index(0)
            .aria_label(tr::screenshot_output::output::more_options())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme.settings_muted())
            .child(
                svg()
                    .path(if open {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    })
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(theme.settings_muted()),
            )
            .child(tr::screenshot_output::output::more_options())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_more_options(cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.toggle_more_options(cx);
                }
            }))
            .into_any_element()
    }

    fn toggle_more_options(&mut self, cx: &mut Context<Self>) {
        self.output.more_open = !self.output.more_open;
        cx.notify();
    }

    /// Colour, scale, border, the @2x suffix and the clipboard's form.
    fn more_option_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = &self.output.settings;
        let mut rows = Vec::new();
        if crate::screenshot_output::encode::srgb_conversion_available() {
            rows.push(self.output_toggle(
                "output-srgb",
                tr::screenshot_output::output::srgb(),
                None,
                keys::CONVERT_TO_SRGB,
                settings.convert_to_srgb,
                cx,
            ));
        }
        rows.push(self.output_toggle(
            "output-scale",
            tr::screenshot_output::output::scale(),
            None,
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
        rows.push(self.output_toggle(
            "output-retina-suffix",
            tr::screenshot_output::file_name::retina_suffix(),
            Some(tr::screenshot_output::file_name::retina_suffix_description()),
            keys::RETINA_SUFFIX,
            settings.retina_suffix,
            cx,
        ));
        if ClipboardFormat::choosable() {
            rows.push(
                self.setting_row(
                    tr::screenshot_output::clipboard::label(),
                    Some(tr::screenshot_output::clipboard::description()),
                    self.select(
                        "output-clipboard",
                        clipboard_label(settings.clipboard_format),
                        MenuKind::ScreenshotOutput(OutputMenu::Clipboard),
                        cx,
                    )
                    .into_any_element(),
                ),
            );
        }
        rows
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

    fn render_name_sheet(&self, sheet: &NameSheet, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let preview =
            crate::screenshot_output::preview_stem(&sheet.preview_settings(&self.output.settings));

        let heading = div()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.settings_text())
            .child(tr::screenshot_output::file_name::hint());

        let preview_row = div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .text_size(px(13.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.settings_text())
                    .child(tr::screenshot_output::file_name::preview_label()),
            )
            .child(div().text_color(theme.settings_muted()).truncate().child(preview));

        let checkbox = |id: &'static str,
                        label: &'static str,
                        checked: bool,
                        toggle: fn(&mut NameSheet),
                        cx: &mut Context<Self>| {
            div()
                .id(id)
                .h(px(16.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .child(
                    div()
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .when(checked, |this| {
                            this.bg(Hsla::from(theme.blue_9)).child(
                                svg()
                                    .path("icons/check.svg")
                                    .size(px(11.))
                                    .text_color(gpui::white()),
                            )
                        })
                        .when(!checked, |this| {
                            this.bg(theme.settings_fill())
                                .border_1()
                                .border_color(theme.settings_border())
                        }),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.settings_text())
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.sheet_edit(cx, toggle)))
        };

        let start = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.settings_text())
                    .child(tr::screenshot_output::file_name::start_number()),
            )
            .child(div().w(px(72.)).child(ui::TextInput::settings(
                &theme,
                "output-increment-start",
                &self.output.start_input,
            )));

        let buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(self.button(
                "output-name-restore",
                (ui::ButtonVariant::Gray, None),
                tr::screenshot_output::file_name::restore(),
                false,
                cx,
                |this, _window, cx| this.restore_name_defaults(cx),
            ).height(px(24.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(11.))
                    .child(self.button(
                        "output-name-cancel",
                        (ui::ButtonVariant::Gray, None),
                        tr::common::cancel(),
                        false,
                        cx,
                        |this, _window, cx| this.close_name_sheet(false, cx),
                    ).height(px(24.)))
                    .child(self.button(
                        "output-name-ok",
                        (ui::ButtonVariant::Blue, None),
                        tr::common::ok(),
                        false,
                        cx,
                        |this, _window, cx| this.close_name_sheet(true, cx),
                    ).height(px(24.))),
            );

        let panel = div()
            .id("output-name-sheet")
            // 574 pt of fill edge to edge with a highlight on the top edge only,
            // as the reference sheet draws it (SET-FN-002).
            .w(px(574.))
            .flex()
            .flex_col()
            .px(px(20.))
            .pt(px(15.))
            .pb(px(17.))
            .rounded(px(12.))
            .relative()
            .top(px(-sheet_lift(self.output.sheet_elapsed())))
            .opacity(sheet_opacity(self.output.sheet_elapsed()))
            .bg(Hsla::from(theme.gray_2))
            .border_t_1()
            .border_color(theme.settings_border())
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(heading)
            .child(
                div()
                    .mt(px(9.))
                    .mx(px(-1.))
                    .child(self.render_name_field(sheet, cx)),
            )
            .child(div().mt(px(14.)).child(preview_row))
            .child(div().mt(px(21.)).child(self.render_token_grid(cx)))
            .child(
                div()
                    .mt(px(15.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(checkbox(
                        "output-remove-illegal",
                        tr::screenshot_output::file_name::remove_illegal(),
                        sheet.remove_illegal,
                        |sheet| sheet.remove_illegal = !sheet.remove_illegal,
                        cx,
                    ))
                    .child(checkbox(
                        "output-use-utc",
                        tr::screenshot_output::file_name::use_utc(),
                        sheet.use_utc,
                        |sheet| sheet.use_utc = !sheet.use_utc,
                        cx,
                    ))
                    .child(start),
            )
            .child(div().mt(px(26.)).child(buttons));

        let opacity = sheet_opacity(self.output.sheet_elapsed());
        div()
            .id("output-name-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.35 * opacity))
            .occlude()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => this.close_name_sheet(false, cx),
                    "enter" => this.close_name_sheet(true, cx),
                    _ => {}
                }
            }))
            .child(panel)
            .into_any_element()
    }

    fn render_name_field(&self, sheet: &NameSheet, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let focus = self.output.field_focus.clone();
        let edit = &sheet.edit;
        let caret = edit.caret;
        let caret_on = caret_visible(self.output.caret_origin.elapsed());
        let caret_bar = || {
            div()
                .w(px(1.5))
                .h(px(15.))
                .when(caret_on, |this| this.bg(Hsla::from(theme.blue_9)))
                .flex_shrink_0()
        };
        let mut children: Vec<gpui::AnyElement> = Vec::new();
        if caret == 0 {
            children.push(caret_bar().into_any_element());
        }
        for piece in pieces(&edit.text) {
            match piece {
                Piece::Token(range, token) => {
                    let end = range.end;
                    let start = range.start;
                    let code: SharedString = token.code().into();
                    children.push(
                        div()
                            .id(SharedString::from(format!("output-field-token-{start}")))
                            .mx(px(3.))
                            .cursor_grab()
                            .child(chip_body(code.clone(), chip_fill(&theme), theme.settings_text()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.output.field_focus, cx);
                                this.sheet_edit(cx, |sheet| sheet.edit.set_caret(end));
                            }))
                            .on_drag(
                                TokenDrag {
                                    token,
                                    from: Some(range.clone()),
                                },
                                move |_, _, _, cx| {
                                    cx.new(|_| TokenDragPreview {
                                        label: code.clone(),
                                        bg: Hsla::from(theme.blue_9),
                                        text: Hsla::from(gpui::white()),
                                    })
                                },
                            )
                            .on_drag_move(cx.listener(
                                move |this, event: &gpui::DragMoveEvent<TokenDrag>, _, _| {
                                    if event.bounds.contains(&event.event.position) {
                                        let after = event.event.position.x > event.bounds.center().x;
                                        this.output.drop_at = Some(if after { end } else { start });
                                    }
                                },
                            ))
                            .on_drop(cx.listener(move |this, drag: &TokenDrag, _, cx| {
                                cx.stop_propagation();
                                this.drop_token(drag, start, cx);
                            }))
                            .into_any_element(),
                    );
                    if caret == end {
                        children.push(caret_bar().into_any_element());
                    }
                }
                Piece::Text(range) => {
                    for (offset, ch) in edit.text[range.clone()].char_indices() {
                        let at = range.start + offset;
                        let after = at + ch.len_utf8();
                        let after_char = after;
                        let glyph = if ch == ' ' { '\u{00a0}' } else { ch };
                        children.push(
                            div()
                                .id(SharedString::from(format!("output-field-char-{at}")))
                                .child(glyph.to_string())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    window.focus(&this.output.field_focus, cx);
                                    this.sheet_edit(cx, |sheet| sheet.edit.set_caret(after));
                                }))
                                .on_drag_move(cx.listener(
                                    move |this, event: &gpui::DragMoveEvent<TokenDrag>, _, _| {
                                        if event.bounds.contains(&event.event.position) {
                                            let after =
                                                event.event.position.x > event.bounds.center().x;
                                            this.output.drop_at =
                                                Some(if after { after_char } else { at });
                                        }
                                    },
                                ))
                                .on_drop(cx.listener(move |this, drag: &TokenDrag, _, cx| {
                                    cx.stop_propagation();
                                    this.drop_token(drag, at, cx);
                                }))
                                .into_any_element(),
                        );
                        if caret == after {
                            children.push(caret_bar().into_any_element());
                        }
                    }
                }
            }
        }
        let len = edit.text.len();
        div()
            .id("output-name-field")
            .track_focus(&focus)
            .h(px(42.))
            .w_full()
            .px(px(6.))
            .pt(px(5.))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .rounded(px(6.))
            .bg(Hsla::from(theme.gray_1))
            .border_1()
            .border_color(theme.settings_border())
            .cursor_text()
            .text_size(px(13.))
            .line_height(px(15.))
            .text_color(theme.settings_text())
            .overflow_hidden()
            .drag_over::<TokenDrag>(move |style, _, _, _| {
                style.border_color(Hsla::from(theme.blue_9))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.output.field_focus, cx);
                this.sheet_edit(cx, |sheet| sheet.edit.end());
            }))
            .on_drop(cx.listener(move |this, drag: &TokenDrag, _, cx| {
                this.output.drop_at = None;
                this.drop_token(drag, len, cx);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.name_field_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .child({
                let entity = cx.entity();
                let focus = self.output.field_focus.clone();
                gpui::canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, cx| {
                        window.handle_input(
                            &focus,
                            gpui::ElementInputHandler::new(bounds, entity),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full()
            })
            .children(children)
    }

    fn render_token_grid(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let token_row = |token: Token, cx: &mut Context<Self>| {
            let code: SharedString = token.code().into();
            div()
                .h(px(15.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.settings_text())
                        .child(tr::screenshot_output::token::with_colon(token_label(token))),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("output-token-{}", token.code())))
                        .cursor_grab()
                        .child(chip_body(code.clone(), chip_fill(&theme), theme.settings_text()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.output.field_focus, cx);
                            this.sheet_edit(cx, |sheet| {
                                let at = sheet.edit.caret;
                                sheet.edit.insert_token_at(token, at);
                            });
                        }))
                        .on_drag(TokenDrag { token, from: None }, move |_, _, _, cx| {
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
                .w(px(168.))
                .flex()
                .flex_col()
                .gap(px(20.))
                .children(tokens.iter().map(|token| token_row(*token, cx)).collect::<Vec<_>>())
        };
        div()
            .w_full()
            .h(px(266.))
            .pt(px(19.))
            .pl(px(60.))
            .flex()
            .flex_row()
            .gap(px(76.))
            .rounded(px(8.))
            .bg(Hsla::from(theme.gray_3))
            .child(column(&TOKEN_COLUMNS.0, cx))
            .child(column(&TOKEN_COLUMNS.1, cx))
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
                None,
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

fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn offset_to_utf16(text: &str, offset: usize) -> usize {
    utf16_len(&text[..offset.min(text.len())])
}

fn offset_from_utf16(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (offset, c) in text.char_indices() {
        if units >= utf16 {
            return offset;
        }
        units += c.len_utf16();
    }
    text.len()
}

fn range_from_utf16(text: &str, range: &std::ops::Range<usize>) -> std::ops::Range<usize> {
    offset_from_utf16(text, range.start)..offset_from_utf16(text, range.end)
}

impl NameSheet {
    fn replace(&mut self, range: Option<std::ops::Range<usize>>, text: &str, mark: bool) {
        let len = self.edit.text.len();
        let range = range
            .or_else(|| self.marked.clone())
            .unwrap_or(self.edit.caret..self.edit.caret);
        let start = range.start.min(len);
        let end = range.end.clamp(start, len);
        let text = single_line(text);
        self.edit.text.replace_range(start..end, &text);
        self.marked = (mark && !text.is_empty()).then(|| start..start + text.len());
        self.edit.caret = start + text.len();
        if !mark {
            self.edit.set_caret(self.edit.caret);
        }
    }
}

impl gpui::EntityInputHandler for SettingsWindow {
    fn text_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        actual_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = &self.output.sheet.as_ref()?.edit.text;
        let range = range_from_utf16(text, &range_utf16);
        actual_range.replace(offset_to_utf16(text, range.start)..offset_to_utf16(text, range.end));
        Some(text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        let edit = &self.output.sheet.as_ref()?.edit;
        let caret = offset_to_utf16(&edit.text, edit.caret);
        Some(gpui::UTF16Selection {
            range: caret..caret,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        let sheet = self.output.sheet.as_ref()?;
        let marked = sheet.marked.as_ref()?;
        let text = &sheet.edit.text;
        Some(offset_to_utf16(text, marked.start)..offset_to_utf16(text, marked.end))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.sheet_edit(cx, |sheet| sheet.marked = None);
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet_edit(cx, |sheet| {
            let range = range_utf16.map(|range| range_from_utf16(&sheet.edit.text, &range));
            sheet.replace(range, new_text, false);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range_utf16: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet_edit(cx, |sheet| {
            let range = range_utf16.map(|range| range_from_utf16(&sheet.edit.text, &range));
            sheet.replace(range, new_text, true);
        });
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: gpui::Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.output.sheet.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_counts_from_the_next_number_until_the_start_changes() {
        let stored = OutputSettings {
            increment_start: 1,
            increment_next: 7,
            ..OutputSettings::default()
        };
        let mut sheet = NameSheet::from_settings(&stored);
        assert_eq!(sheet.preview_settings(&stored).increment_next, 7);
        sheet.start = 40;
        sheet.start_changed = true;
        assert_eq!(sheet.preview_settings(&stored).increment_next, 40);
    }

    #[test]
    fn composed_text_replaces_its_marked_run() {
        let mut sheet = NameSheet::from_settings(&OutputSettings {
            file_name_template: "Cap ".into(),
            ..OutputSettings::default()
        });
        assert_eq!(sheet.edit.caret, 0, "the sheet opens with the caret at the start");
        sheet.edit.end();
        sheet.replace(None, "´", true);
        assert_eq!(sheet.edit.text, "Cap ´");
        assert_eq!(sheet.marked, Some(4..6));
        sheet.replace(None, "é", false);
        assert_eq!(sheet.edit.text, "Cap é");
        assert_eq!(sheet.marked, None);
        assert_eq!(sheet.edit.caret, "Cap é".len());
        sheet.replace(None, "%y", false);
        assert_eq!(sheet.edit.text, "Cap é%y");
        sheet.replace(Some(0..3), "Shot\n", false);
        assert_eq!(sheet.edit.text, "Shot  é%y");
    }

    #[test]
    fn utf16_offsets_round_trip() {
        let text = "a😀é%y";
        for offset in [0, 1, 5, 7, 9] {
            assert_eq!(offset_from_utf16(text, offset_to_utf16(text, offset)), offset);
        }
        assert_eq!(offset_to_utf16(text, 5), 3);
    }

    #[test]
    fn the_sheet_fades_in_and_slides_down_into_place() {
        use std::time::Duration;
        let ms = |n| Duration::from_millis(n);
        assert_eq!(sheet_opacity(ms(0)), 0.);
        assert_eq!(sheet_opacity(ms(SHEET_FADE.delay_ms)), 0.);
        assert_eq!(sheet_opacity(ms(SHEET_FADE.end_ms())), 1.);
        assert_eq!(sheet_lift(ms(0)), SHEET_SLIDE_PT);
        assert_eq!(sheet_lift(ms(SHEET_SLIDE.end_ms())), 0.);
        let (mut opacity, mut lift) = (0., SHEET_SLIDE_PT);
        for step in 0..=SHEET_FADE.end_ms().max(SHEET_SLIDE.end_ms()) {
            let (o, l) = (sheet_opacity(ms(step)), sheet_lift(ms(step)));
            assert!((0. ..=1.).contains(&o) && o >= opacity);
            assert!((0. ..=SHEET_SLIDE_PT).contains(&l) && l <= lift);
            (opacity, lift) = (o, l);
        }
        assert_eq!((opacity, lift), (1., 0.));
        // Reduce Motion shows the sheet settled.
        assert_eq!(sheet_opacity(Duration::MAX), 1.);
        assert_eq!(sheet_lift(Duration::MAX), 0.);
        assert!((cubic_bezier(0.42, 0., 0.58, 1., 0.5) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn the_caret_blinks_600_on_400_off() {
        use std::time::Duration;
        assert!(caret_visible(Duration::ZERO));
        assert!(caret_visible(Duration::from_millis(599)));
        assert!(!caret_visible(Duration::from_millis(600)));
        assert!(!caret_visible(Duration::from_millis(999)));
        assert!(caret_visible(Duration::from_millis(1000)));
        assert_eq!(until_caret_flips(Duration::ZERO), Duration::from_millis(600));
        assert_eq!(until_caret_flips(Duration::from_millis(700)), Duration::from_millis(300));
        assert_eq!(until_caret_flips(Duration::from_millis(1250)), Duration::from_millis(350));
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
