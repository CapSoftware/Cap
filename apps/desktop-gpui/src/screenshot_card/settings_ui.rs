//! Settings › Screenshots: "After you capture" and the card's appearance and
//! behaviour.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    ScrollAnchor, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use super::settings::{
    self, Action, AfterCapture, AutoCloseAction, Change, ClipboardWhenBoth, SaveButton, Settings,
    Side,
};
use crate::{
    i18n::tr,
    settings_window::{MenuKind, Page, SettingsWindow},
    ui,
};

/// The page's own state: the size slider while it is dragged, and whether
/// the last switch was refused for turning everything off.
#[derive(Default)]
pub(crate) struct PageState {
    size_track: Rc<Cell<Option<Bounds<Pixels>>>>,
    size_dragging: bool,
    refused: bool,
    /// Where "After you capture" sits on the General page, for the
    /// Shortcuts page's link to scroll to.
    anchor: Option<ScrollAnchor>,
    scroll_request: bool,
}

impl PageState {
    pub(crate) fn clear_scroll_request(&mut self) {
        self.scroll_request = false;
    }

    #[cfg(test)]
    pub(crate) fn scroll_requested(&self) -> bool {
        self.scroll_request
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardMenu {
    Position,
    AutoCloseAction,
    Interval,
    SaveButton,
    ClipboardWhenBoth,
}

const SIDES: [Side; 2] = [Side::Left, Side::Right];
const AUTO_CLOSE_ACTIONS: [AutoCloseAction; 2] =
    [AutoCloseAction::SaveAndClose, AutoCloseAction::Close];
const SAVE_BUTTONS: [SaveButton; 2] = [SaveButton::ExportLocation, SaveButton::Ask];
const CLIPBOARD_CHOICES: [ClipboardWhenBoth; 2] =
    [ClipboardWhenBoth::Link, ClipboardWhenBoth::Image];

fn clipboard_label(choice: ClipboardWhenBoth) -> &'static str {
    match choice {
        ClipboardWhenBoth::Link => tr::screenshot_card::after_capture::clipboard_link(),
        ClipboardWhenBoth::Image => tr::screenshot_card::after_capture::clipboard_image(),
    }
}

fn side_label(side: Side) -> &'static str {
    match side {
        Side::Left => tr::screenshot_card::settings::position_left(),
        Side::Right => tr::screenshot_card::settings::position_right(),
    }
}

fn auto_close_action_label(action: AutoCloseAction) -> &'static str {
    match action {
        AutoCloseAction::SaveAndClose => tr::screenshot_card::settings::save_and_close(),
        AutoCloseAction::Close => tr::screenshot_card::settings::close(),
    }
}

/// ⌥ (Alt elsewhere) on Save does the other choice, so the hint names
/// whichever one that is.
fn save_button_hint(button: SaveButton) -> &'static str {
    match (button, cfg!(target_os = "macos")) {
        (SaveButton::ExportLocation, true) => {
            tr::screenshot_card::settings::save_button_description()
        }
        (SaveButton::ExportLocation, false) => {
            tr::screenshot_card::settings::save_button_description_alt()
        }
        (SaveButton::Ask, true) => tr::screenshot_card::settings::save_button_description_ask(),
        (SaveButton::Ask, false) => {
            tr::screenshot_card::settings::save_button_description_ask_alt()
        }
    }
}

/// The key that keeps a card dragged out: ⌥ on macOS, Alt elsewhere.
fn close_after_drag_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        tr::screenshot_card::settings::close_after_drag_description()
    } else {
        tr::screenshot_card::settings::close_after_drag_description_alt()
    }
}

fn save_button_label(button: SaveButton) -> &'static str {
    match button {
        SaveButton::ExportLocation => tr::screenshot_card::settings::save_to_export_location(),
        SaveButton::Ask => tr::screenshot_card::settings::ask_where(),
    }
}

pub(crate) fn interval_label(secs: u32) -> String {
    if secs < 60 {
        tr::screenshot_card::settings::seconds(secs as usize)
    } else {
        tr::screenshot_card::settings::minutes((secs / 60) as usize)
    }
}

fn action_label(action: Action) -> (&'static str, Option<&'static str>) {
    match action {
        Action::ShowCard => (
            tr::screenshot_card::after_capture::show_card(),
            Some(tr::screenshot_card::after_capture::show_card_description()),
        ),
        Action::Copy => (tr::screenshot_card::after_capture::copy(), None),
        Action::Save => (
            tr::screenshot_card::after_capture::save(),
            Some(tr::screenshot_card::after_capture::save_description()),
        ),
        Action::Upload => (
            tr::screenshot_card::after_capture::upload(),
            Some(tr::screenshot_card::after_capture::upload_description()),
        ),
        Action::OpenEditor => (tr::screenshot_card::after_capture::open_editor(), None),
        Action::Pin => (tr::screenshot_card::after_capture::pin(), None),
    }
}

fn after_capture_phrase(steps: &[Action]) -> String {
    let words: Vec<&str> = steps
        .iter()
        .map(|step| match step {
            Action::ShowCard => tr::screenshot_output::after_capture::show_card(),
            Action::Copy => tr::screenshot_output::after_capture::copy(),
            Action::Save => tr::screenshot_output::after_capture::save(),
            Action::Upload => tr::screenshot_output::after_capture::upload(),
            Action::OpenEditor => tr::screenshot_output::after_capture::open_editor(),
            Action::Pin => tr::screenshot_output::after_capture::pin(),
        })
        .collect();
    match words.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [rest @ .., last] => {
            let mut head = rest[0].to_string();
            for word in &rest[1..] {
                head = tr::screenshot_output::after_capture::list(&head, word);
            }
            tr::screenshot_output::after_capture::pair(&head, last)
        }
    }
}

fn size_fraction(size: usize) -> f32 {
    size as f32 / (settings::SIZE_STEPS.len() - 1) as f32
}

fn size_at(fraction: f32) -> usize {
    ((fraction.clamp(0., 1.) * (settings::SIZE_STEPS.len() - 1) as f32).round()) as usize
}

impl SettingsWindow {
    /// The one place After capture is set: Settings › Shortcuts links here.
    pub(crate) fn open_after_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_page(Page::General, window, cx);
        self.screenshot_card.anchor = Some(ScrollAnchor::for_handle(self.page_scroll.clone()));
        self.screenshot_card.scroll_request = true;
        cx.notify();
    }

    /// Run from the window's render, where scrolling can happen.
    pub(crate) fn scroll_to_after_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::General || !self.screenshot_card.scroll_request {
            return;
        }
        self.screenshot_card.scroll_request = false;
        if let Some(anchor) = &self.screenshot_card.anchor {
            anchor.scroll_to(window, cx);
        }
        window.request_animation_frame();
    }

    /// Settings › Shortcuts: where After capture lives now.
    pub(crate) fn render_after_capture_link(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.setting_row(
            tr::settings::shortcuts::after_screenshot::title(),
            Some(tr::settings::shortcuts::after_screenshot::hint()),
            ui::Button::settings(
                &self.theme,
                "after-capture-open",
                ui::ButtonVariant::Gray,
                ui::ButtonSize::Sm,
            )
            .label(tr::screenshot_card::after_capture::open())
            .on_click(cx.listener(|this, _, window, cx| this.open_after_capture(window, cx)))
            .into_any_element(),
        )
    }

    pub(crate) fn render_after_capture(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let after = Settings::load().after;
        let actions: Vec<Action> = Action::ALL
            .into_iter()
            .filter(|action| action.available())
            .collect();
        let chips = div().flex().flex_row().flex_wrap().gap(px(8.)).children(
            actions
                .iter()
                .map(|action| self.after_capture_chip(*action, after.get(*action), cx)),
        );
        let on: Vec<Action> = actions
            .iter()
            .copied()
            .filter(|action| after.get(*action))
            .collect();
        let summary = div()
            .text_size(px(12.))
            .text_color(self.theme.settings_muted())
            .child(tr::screenshot_output::after_capture::summary(
                &after_capture_phrase(&on),
            ));
        let mut rows: Vec<gpui::AnyElement> = vec![
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .px(px(16.))
                .py(px(12.))
                .child(chips)
                .child(summary)
                .into_any_element(),
        ];
        // Copy and Upload both want the clipboard: which one ends there.
        if after.copy && after.upload && Action::Upload.available() {
            let choice = Settings::load().card.clipboard_when_both;
            rows.push(
                self.setting_row(
                    tr::screenshot_card::after_capture::clipboard(),
                    Some(tr::screenshot_card::after_capture::clipboard_description()),
                    self.select(
                        "after-capture-clipboard",
                        clipboard_label(choice),
                        MenuKind::ScreenshotCard(CardMenu::ClipboardWhenBoth),
                        cx,
                    )
                    .into_any_element(),
                ),
            );
        }
        if self.screenshot_card.refused {
            rows.push(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(self.theme.settings_muted())
                    .child(tr::screenshot_card::after_capture::at_least_one())
                    .into_any_element(),
            );
        }
        let section = self.section(
            tr::screenshot_card::after_capture::title(),
            None,
            None,
            vec![self.rows(rows).into_any_element()],
        );
        div()
            .id("settings-after-capture")
            .debug_selector(|| "settings-after-capture".into())
            .when_some(self.screenshot_card.anchor.clone(), |this, anchor| {
                this.anchor_scroll(Some(anchor))
            })
            .child(section)
            .into_any_element()
    }

    fn after_capture_chip(
        &self,
        action: Action,
        on: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let (label, description) = action_label(action);
        let (bg, border, text) = if on {
            (
                Hsla::from(theme.blue_3),
                Hsla::from(theme.blue_8),
                Hsla::from(theme.blue_11),
            )
        } else {
            (
                theme.settings_fill(),
                theme.settings_border(),
                theme.settings_text(),
            )
        };
        div()
            .id(gpui::SharedString::from(format!(
                "after-capture-{action:?}"
            )))
            .tab_index(0)
            .role(gpui::Role::Switch)
            .aria_toggled(if on {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .aria_label(label)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .h(px(28.))
            .px(px(11.))
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(px(12.))
            .text_color(text)
            .cursor_pointer()
            .when(on, |this| {
                this.child(
                    gpui::svg()
                        .path("icons/check.svg")
                        .size(px(12.))
                        .flex_shrink_0()
                        .text_color(text),
                )
            })
            .child(label)
            .when_some(description, |this, description| {
                this.tooltip(move |_, cx| {
                    ui::Tooltip::new(&theme, description)
                        .style(ui::TooltipStyle::Light)
                        .view(cx)
                })
            })
            .on_click(cx.listener(move |this, _, _, cx| this.set_after_capture(action, !on, cx)))
            .into_any_element()
    }

    fn set_after_capture(&mut self, action: Action, on: bool, cx: &mut Context<Self>) {
        let current = Settings::load().after;
        match current.with(action, on) {
            Some(next) => {
                self.screenshot_card.refused = false;
                if !settings::set_after_capture(next) {
                    tracing::warn!("saving the after-capture settings failed");
                }
                cx.defer(crate::app_windows::reload_main_screenshot_prefs);
            }
            None => self.screenshot_card.refused = true,
        }
        cx.notify();
    }

    fn card_change(&mut self, change: Change, cx: &mut Context<Self>) {
        if !settings::apply(change) {
            tracing::warn!("saving a screenshot card setting failed");
        }
        cx.defer(crate::screenshot_card::settings_changed);
        cx.notify();
    }

    /// Two sections, as the reference reads: where the overlay sits and how
    /// big it is, then what it does, with closing and the Save button in a
    /// group of their own.
    pub(crate) fn render_screenshot_card(&self, cx: &mut Context<Self>) -> [gpui::AnyElement; 2] {
        let prefs = Settings::load().card;
        let auto_close = prefs.auto_close;
        let follow = prefs.follow_active_screen;
        let close_after_drag = prefs.close_after_drag;
        let close_after_upload = prefs.close_after_upload;
        let appearance = vec![
            self.setting_row(
                tr::screenshot_card::settings::position(),
                None,
                self.select(
                    "screenshot-card-position",
                    side_label(prefs.side),
                    MenuKind::ScreenshotCard(CardMenu::Position),
                    cx,
                )
                .into_any_element(),
            ),
            self.setting_row(
                tr::screenshot_card::settings::follow_active_screen(),
                None,
                self.toggle(
                    "screenshot-card-follow",
                    tr::screenshot_card::settings::follow_active_screen(),
                    follow,
                    cx,
                    move |this, cx| this.card_change(Change::FollowActiveScreen(!follow), cx),
                )
                .into_any_element(),
            ),
            self.render_card_size(prefs.size, cx),
        ];
        let mut behavior = vec![
            self.setting_row(
                tr::screenshot_card::settings::auto_close(),
                None,
                self.toggle(
                    "screenshot-card-auto-close",
                    tr::screenshot_card::settings::auto_close(),
                    auto_close,
                    cx,
                    move |this, cx| this.card_change(Change::AutoClose(!auto_close), cx),
                )
                .into_any_element(),
            ),
        ];
        // Shown either way, greyed out until auto-close is on.
        behavior.push(
            self.setting_row(
                tr::screenshot_card::settings::auto_close_action(),
                None,
                self.select(
                    "screenshot-card-auto-close-action",
                    auto_close_action_label(prefs.auto_close_action),
                    MenuKind::ScreenshotCard(CardMenu::AutoCloseAction),
                    cx,
                )
                .disabled(!auto_close)
                .into_any_element(),
            ),
        );
        behavior.push(
            self.setting_row(
                tr::screenshot_card::settings::interval(),
                None,
                self.select(
                    "screenshot-card-interval",
                    interval_label(prefs.auto_close_secs),
                    MenuKind::ScreenshotCard(CardMenu::Interval),
                    cx,
                )
                .disabled(!auto_close)
                .into_any_element(),
            ),
        );
        let mut closing = Vec::new();
        if super::native::drag_supported() {
            closing.push(
                self.setting_row(
                    tr::screenshot_card::settings::close_after_drag(),
                    Some(close_after_drag_hint()),
                    self.toggle(
                        "screenshot-card-close-after-drag",
                        tr::screenshot_card::settings::close_after_drag(),
                        close_after_drag,
                        cx,
                        move |this, cx| {
                            this.card_change(Change::CloseAfterDrag(!close_after_drag), cx)
                        },
                    )
                    .into_any_element(),
                ),
            );
        }
        closing.push(
            self.setting_row(
                tr::screenshot_card::settings::close_after_upload(),
                None,
                self.toggle(
                    "screenshot-card-close-after-upload",
                    tr::screenshot_card::settings::close_after_upload(),
                    close_after_upload,
                    cx,
                    move |this, cx| {
                        this.card_change(Change::CloseAfterUpload(!close_after_upload), cx)
                    },
                )
                .into_any_element(),
            ),
        );
        closing.push(
            self.setting_row(
                tr::screenshot_card::settings::save_button(),
                Some(save_button_hint(prefs.save_button)),
                self.select(
                    "screenshot-card-save-button",
                    save_button_label(prefs.save_button),
                    MenuKind::ScreenshotCard(CardMenu::SaveButton),
                    cx,
                )
                .into_any_element(),
            ),
        );
        [
            self.section(
                tr::screenshot_card::settings::appearance_title(),
                None,
                None,
                vec![self.rows(appearance).into_any_element()],
            )
            .into_any_element(),
            self.section(
                tr::screenshot_card::settings::behavior_title(),
                None,
                None,
                vec![
                    self.rows(behavior).into_any_element(),
                    self.rows(closing).into_any_element(),
                ],
            )
            .into_any_element(),
        ]
    }

    fn render_card_size(&self, size: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let slider = ui::Slider::new(
            "screenshot-card-size",
            size_fraction(size),
            self.screenshot_card.size_track.clone(),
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
        .on_drag_start(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
            this.screenshot_card.size_dragging = true;
            this.set_card_size_from(event.position, cx);
        }));
        self.setting_row(
            tr::screenshot_card::settings::card_size(),
            None,
            div()
                .id("screenshot-card-size-row")
                .tab_index(0)
                .aria_label(tr::screenshot_card::settings::card_size())
                .flex()
                .flex_col()
                .w(px(180.))
                .child(div().flex().items_center().child(slider))
                // A dot under each of the five stops.
                .child(div().relative().w_full().h(px(3.)).mt(px(2.)).children(
                    (0..settings::SIZE_STEPS.len()).map(|stop| {
                        div()
                            .absolute()
                            .top_0()
                            .left(gpui::relative(size_fraction(stop)))
                            .ml(px(-1.5))
                            .size(px(3.))
                            .rounded_full()
                            .bg(theme.settings_muted())
                    }),
                ))
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    let next = match event.keystroke.key.as_str() {
                        "left" | "down" => size.saturating_sub(1),
                        "right" | "up" => (size + 1).min(settings::SIZE_STEPS.len() - 1),
                        _ => return,
                    };
                    if next != size {
                        this.card_change(Change::Size(next), cx);
                    }
                }))
                .into_any_element(),
        )
    }

    fn set_card_size_from(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(track) = self.screenshot_card.size_track.get() else {
            return;
        };
        let Some(fraction) = ui::fraction_from_x(position.x, track) else {
            return;
        };
        let size = size_at(fraction);
        if size != Settings::load().card.size {
            self.card_change(Change::Size(size), cx);
        }
    }

    pub(crate) fn render_card_size_drag_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.screenshot_card.size_dragging {
            return None;
        }
        Some(
            ui::Slider::drag_layer(
                "screenshot-card-size-drag",
                cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.set_card_size_from(event.position, cx);
                }),
                cx.listener(|this, _, _, cx| {
                    this.screenshot_card.size_dragging = false;
                    cx.notify();
                }),
            )
            .into_any_element(),
        )
    }

    pub(crate) fn screenshot_card_menu_items(&self, menu: CardMenu) -> Vec<ui::MenuItem> {
        let prefs = Settings::load().card;
        match menu {
            CardMenu::Position => SIDES
                .iter()
                .map(|side| ui::MenuItem::new(side_label(*side), *side == prefs.side))
                .collect(),
            CardMenu::AutoCloseAction => AUTO_CLOSE_ACTIONS
                .iter()
                .map(|action| {
                    ui::MenuItem::new(
                        auto_close_action_label(*action),
                        *action == prefs.auto_close_action,
                    )
                })
                .collect(),
            CardMenu::Interval => settings::AUTO_CLOSE_INTERVALS
                .iter()
                .map(|secs| {
                    ui::MenuItem::new(interval_label(*secs), *secs == prefs.auto_close_secs)
                })
                .collect(),
            CardMenu::SaveButton => SAVE_BUTTONS
                .iter()
                .map(|button| {
                    ui::MenuItem::new(save_button_label(*button), *button == prefs.save_button)
                })
                .collect(),
            CardMenu::ClipboardWhenBoth => CLIPBOARD_CHOICES
                .iter()
                .map(|choice| {
                    ui::MenuItem::new(
                        clipboard_label(*choice),
                        *choice == prefs.clipboard_when_both,
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn screenshot_card_choose(
        &mut self,
        menu: CardMenu,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let change = match menu {
            CardMenu::Position => SIDES.get(index).copied().map(Change::Side),
            CardMenu::AutoCloseAction => AUTO_CLOSE_ACTIONS
                .get(index)
                .copied()
                .map(Change::AutoCloseAction),
            CardMenu::Interval => settings::AUTO_CLOSE_INTERVALS
                .get(index)
                .copied()
                .map(Change::AutoCloseSeconds),
            CardMenu::SaveButton => SAVE_BUTTONS.get(index).copied().map(Change::SaveButton),
            CardMenu::ClipboardWhenBoth => CLIPBOARD_CHOICES
                .get(index)
                .copied()
                .map(Change::ClipboardWhenBoth),
        };
        if let Some(change) = change {
            self.card_change(change, cx);
        }
    }
}

/// The main window's Copy and Editor switches: the same choice as the
/// settings page, refused when it would leave nothing on.
pub(crate) fn switch_from_main_window(action: Action, on: bool) -> Option<AfterCapture> {
    let next = Settings::load().after.with(action, on)?;
    settings::set_after_capture(next).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_slider_has_five_stops() {
        assert_eq!(settings::SIZE_STEPS.len(), 5);
        for size in 0..settings::SIZE_STEPS.len() {
            assert_eq!(size_at(size_fraction(size)), size);
        }
        assert_eq!(size_at(-1.), 0);
        assert_eq!(size_at(2.), 4);
        assert_eq!(size_at(0.6), 2);
    }

    #[test]
    fn intervals_read_as_seconds_then_minutes() {
        assert_eq!(
            settings::AUTO_CLOSE_INTERVALS.map(interval_label),
            [
                "5 seconds",
                "10 seconds",
                "15 seconds",
                "30 seconds",
                "1 minute",
                "2 minutes",
                "5 minutes",
                "10 minutes",
            ]
        );
    }

    /// Off macOS every card hint names Alt, in every language: no ⌥ or ⌘.
    #[test]
    fn hints_off_macos_name_alt_in_every_language() {
        let locales = [
            include_str!("../../locales/en.toml"),
            include_str!("../../locales/de.toml"),
            include_str!("../../locales/es.toml"),
            include_str!("../../locales/fr.toml"),
            include_str!("../../locales/hi.toml"),
            include_str!("../../locales/ja.toml"),
            include_str!("../../locales/zh-CN.toml"),
        ];
        for locale in locales {
            for key in [
                "close_after_drag_description_alt = ",
                "save_button_description_alt = ",
                "save_button_description_ask_alt = ",
            ] {
                let line = locale
                    .lines()
                    .find(|line| line.starts_with(key))
                    .unwrap_or_else(|| panic!("{key} missing"));
                assert!(line.contains("Alt"), "{line}");
                assert!(!line.contains(['⌘', '⌥', '⌃', '⇧']), "{line}");
            }
        }
        let hint = close_after_drag_hint();
        assert_eq!(hint.contains('⌥'), cfg!(target_os = "macos"), "{hint}");
    }
}
