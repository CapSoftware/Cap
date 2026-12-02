//! "Set as default screenshot tool?": a 500 x 530 window with two pages.
//! The first asks; the second walks through turning off the macOS
//! screenshot shortcuts, and Done checks that macOS really let go of the
//! keys before Cap takes them. Opened from Settings › Shortcuts and from
//! onboarding; the logic lives in `screenshot_shortcuts`.

use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, FontWeight, Global, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div,
    prelude::FluentBuilder, px, size, svg,
};

use crate::i18n::tr;
use crate::screenshot_shortcuts;
use crate::theme::{LocaleFont as _, Theme};

pub const WIDTH: f32 = 500.;
pub const HEIGHT: f32 = 530.;

/// Measured on the reference: both buttons 120 x 32, 20 apart, centred on
/// y = 491; the art 110 x 99 from y = 117; the title centred on y = 274; the
/// step icons 38 x 38 at x = 46, text from x = 105.
const BUTTON_WIDTH: f32 = 120.;
const BUTTON_HEIGHT: f32 = 32.;
const BUTTON_GAP: f32 = 20.;
const BUTTONS_BOTTOM: f32 = 22.;
const ART_TOP: f32 = 117.;
const ART_WIDTH: f32 = 110.;
const ART_HEIGHT: f32 = 99.;
const STEP_ICON: f32 = 38.;
const STEP_LEFT: f32 = 46.;
const STEP_TEXT_LEFT: f32 = 105.;
const STEP_TOPS: [f32; 4] = [95., 170., 243., 314.];
/// The title and the body's first line, as measured: glyph tops at y = 264
/// and y = 311 for 27 pt bold and 13 pt text.
const TITLE_SIZE: f32 = 27.;
const STEP_TEXT_SIZE: f32 = 15.;
const STEP_LINE: f32 = 17.;

/// `**word**` marks the words a step sets in bold, the way the reference
/// does for the names of the panes and buttons. Returns the plain text and
/// the byte ranges to embolden.
pub fn emphasis(text: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let mut plain = String::with_capacity(text.len());
    let mut ranges = Vec::new();
    let mut open: Option<usize> = None;
    let mut rest = text;
    while let Some(at) = rest.find("**") {
        plain.push_str(&rest[..at]);
        match open.take() {
            Some(start) => ranges.push(start..plain.len()),
            None => open = Some(plain.len()),
        }
        rest = &rest[at + 2..];
    }
    plain.push_str(rest);
    (plain, ranges)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Intro,
    Steps,
}

struct ToolWindow(Option<WindowHandle<ScreenshotToolWindow>>);

impl Global for ToolWindow {}

pub struct ScreenshotToolWindow {
    theme: Theme,
    page: Page,
    focus: FocusHandle,
    checking: bool,
    /// Whether a passing Done takes ⇧⌘3 and ⇧⌘4. The settings notice opens
    /// the steps only to turn the macOS keys off, so it leaves bindings be.
    assigns: bool,
    /// One sender per caller waiting on this window; dropped when it goes.
    closed: Vec<flume::Sender<()>>,
}

/// Open the window on `page`, or bring an open one forward. The task ends
/// when the flow is over, so a caller can re-read the shortcuts.
pub fn open(page: Page, assigns: bool, cx: &mut App) -> Task<()> {
    let (closed, on_close) = flume::bounded::<()>(1);
    // An open window takes on the stronger request: the setup flow assigns
    // even if the window was opened only to show the steps.
    if let Some(handle) = cx.try_global::<ToolWindow>().and_then(|tool| tool.0)
        && handle
            .update(cx, |view, window, cx| {
                view.assigns |= assigns;
                view.closed.push(closed.clone());
                window.activate_window();
                cx.notify();
            })
            .is_ok()
    {
        drop(closed);
        cx.activate(true);
        return cx.spawn(async move |_| {
            let _ = on_close.recv_async().await;
        });
    }
    let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(tr::shot_entry::defaults::intro_title().into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: true,
            ..Default::default()
        },
        move |window, cx| {
            cx.new(|cx| ScreenshotToolWindow::new(page, assigns, closed, window, cx))
        },
    );
    match handle {
        Ok(handle) => {
            cx.set_global(ToolWindow(Some(handle)));
            handle
                .update(cx, |view, window, cx| window.focus(&view.focus, cx))
                .ok();
            cx.activate(true);
            cx.spawn(async move |_| {
                let _ = on_close.recv_async().await;
            })
        }
        Err(error) => {
            tracing::error!("screenshot tool window failed to open: {error:#}");
            Task::ready(())
        }
    }
}

/// The demo hook's buttons, for machines where synthetic clicks are dropped.
#[cfg(debug_assertions)]
pub fn demo_press(primary: bool, cx: &mut App) {
    if let Some(handle) = cx.try_global::<ToolWindow>().and_then(|tool| tool.0) {
        handle
            .update(cx, |view, window, cx| {
                if primary {
                    view.primary(window, cx);
                } else {
                    view.secondary(window, cx);
                }
            })
            .ok();
    }
}

impl ScreenshotToolWindow {
    fn new(
        page: Page,
        assigns: bool,
        closed: flume::Sender<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.on_window_should_close(cx, |_, cx| {
            cx.defer(|cx| {
                if cx.has_global::<ToolWindow>() {
                    cx.global_mut::<ToolWindow>().0 = None;
                }
            });
            true
        });
        crate::theme::bind_window(window, cx);
        Self {
            theme: Theme::for_window(window, cx, false),
            page,
            focus: cx.focus_handle(),
            checking: false,
            assigns,
            closed: vec![closed],
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.has_global::<ToolWindow>() {
            cx.global_mut::<ToolWindow>().0 = None;
        }
        self.closed.clear();
        window.remove_window();
    }

    /// Yes! / Done: check macOS, then take the keys or show the steps.
    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        let page = self.page;
        let read = screenshot_shortcuts::read_owned_task(cx);
        cx.spawn_in(window, async move |this, cx| {
            let owned = read.await;
            let next = screenshot_shortcuts::after_check(
                page == Page::Steps,
                screenshot_shortcuts::keys_free(&owned),
            );
            if next == screenshot_shortcuts::AfterCheck::Warn {
                screenshot_shortcuts::warn_not_disabled();
            }
            this.update_in(cx, |this, window, cx| {
                this.checking = false;
                match next {
                    screenshot_shortcuts::AfterCheck::TakeKeys => {
                        let closed = std::mem::take(&mut this.closed);
                        if !(this.assigns && screenshot_shortcuts::assign_system_defaults(cx)) {
                            this.close(window, cx);
                            drop(closed);
                            return;
                        }
                        // The ⇧⌘5 question sits on this window; it closes
                        // once that is answered.
                        let answered = screenshot_shortcuts::ask_all_in_one();
                        cx.spawn_in(window, async move |this, cx| {
                            let yes = answered.recv_async().await.unwrap_or(false);
                            this.update_in(cx, |this, window, cx| {
                                if yes {
                                    screenshot_shortcuts::assign_all_in_one(cx);
                                }
                                this.close(window, cx);
                            })
                            .ok();
                            drop(closed);
                        })
                        .detach();
                    }
                    screenshot_shortcuts::AfterCheck::ShowSteps => {
                        this.page = Page::Steps;
                        cx.notify();
                    }
                    screenshot_shortcuts::AfterCheck::Warn => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn secondary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        tracing::info!(page = ?self.page, "screenshot tool setup left for later");
        self.close(window, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" => self.primary(window, cx),
            "escape" => self.secondary(window, cx),
            _ => {}
        }
    }

    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let (fill, hover, text) = if primary {
            (
                Hsla::from(theme.blue_9),
                Hsla::from(theme.blue_10),
                gpui::white(),
            )
        } else {
            (
                Hsla::from(theme.gray_4),
                Hsla::from(theme.gray_5),
                Hsla::from(theme.gray_12),
            )
        };
        div()
            .id(id)
            .w(px(BUTTON_WIDTH))
            .h(px(BUTTON_HEIGHT))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(fill)
            .hover(move |style| style.bg(hover))
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(text)
            .when(primary && self.checking, |el| el.opacity(0.6))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                if primary {
                    this.primary(window, cx);
                } else {
                    this.secondary(window, cx);
                }
            }))
    }

    fn render_intro(&self) -> impl IntoElement {
        let theme = self.theme;
        let key = |label: &'static str| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(51.))
                .rounded(px(10.))
                .bg(Hsla::from(theme.gray_12))
                .border_b(px(4.))
                .border_color(Hsla::from(theme.gray_10))
                .text_size(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Hsla::from(theme.gray_1))
                .child(label)
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .mt(px(ART_TOP))
                    .w(px(ART_WIDTH))
                    .h(px(ART_HEIGHT))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(key("⇧"))
                            .child(key("⌘")),
                    )
                    .child(
                        svg()
                            .path("icons/screenshot.svg")
                            .size(px(34.))
                            .text_color(Hsla::from(theme.gray_11)),
                    ),
            )
            .child(
                div()
                    .mt(px(41.))
                    .h(px(32.))
                    .line_height(px(32.))
                    .text_size(px(TITLE_SIZE))
                    .font_weight(FontWeight::BOLD)
                    .text_color(Hsla::from(theme.gray_12))
                    .child(tr::shot_entry::defaults::intro_title()),
            )
            .child(
                div()
                    .mt(px(17.))
                    .w(px(300.))
                    .text_center()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Hsla::from(theme.gray_11))
                    .child(tr::shot_entry::defaults::intro_message()),
            )
    }

    fn emphasized(&self, text: &'static str) -> gpui::AnyElement {
        let (plain, ranges) = emphasis(text);
        let strong = gpui::HighlightStyle {
            color: Some(Hsla::from(self.theme.gray_12)),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        gpui::StyledText::new(plain)
            .with_highlights(ranges.into_iter().map(move |range| (range, strong)))
            .into_any_element()
    }

    fn render_steps(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let text = Hsla::from(theme.gray_10);
        let strong = Hsla::from(theme.gray_12);
        let icon = |path: &'static str| {
            div()
                .flex_shrink_0()
                .size(px(STEP_ICON))
                .rounded(px(9.))
                .bg(Hsla::from(theme.gray_4))
                .flex()
                .items_center()
                .justify_center()
                .child(svg().path(path).size(px(20.)).text_color(strong))
        };
        let rows: [(&'static str, gpui::AnyElement); 4] = [
            (
                "icons/settings.svg",
                div()
                    .flex()
                    .child(tr::shot_entry::steps::one_before())
                    .child(
                        div()
                            .id("screenshot-tool-open-settings")
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.blue_11))
                            .cursor_pointer()
                            .child(tr::shot_entry::steps::one_link())
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url(screenshot_shortcuts::KEYBOARD_SETTINGS_URL)
                            })),
                    )
                    .child(tr::shot_entry::steps::one_after())
                    .into_any_element(),
            ),
            (
                "icons/keyboard.svg",
                self.emphasized(tr::shot_entry::steps::two()),
            ),
            (
                "icons/screenshot.svg",
                self.emphasized(tr::shot_entry::steps::three()),
            ),
            (
                "icons/circle-check.svg",
                self.emphasized(tr::shot_entry::steps::four()),
            ),
        ];
        div().absolute().inset_0().children(
            rows.into_iter()
                .zip(STEP_TOPS)
                .map(move |((path, line), top)| {
                    div()
                        .absolute()
                        .top(px(top))
                        .left(px(STEP_LEFT))
                        .right(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(STEP_TEXT_LEFT - STEP_LEFT - STEP_ICON))
                        .child(icon(path))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(STEP_TEXT_SIZE))
                                .line_height(px(STEP_LINE))
                                .text_color(text)
                                .child(line),
                        )
                }),
        )
    }
}

impl Render for ScreenshotToolWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme.refresh(window, cx, false);
        let (secondary, primary) = match self.page {
            Page::Intro => (
                tr::shot_entry::defaults::intro_cancel(),
                tr::shot_entry::defaults::intro_accept(),
            ),
            Page::Steps => (
                tr::shot_entry::defaults::later(),
                tr::shot_entry::defaults::done(),
            ),
        };
        let body = match self.page {
            Page::Intro => self.render_intro().into_any_element(),
            Page::Steps => self.render_steps(cx).into_any_element(),
        };
        div()
            .id(SharedString::from("screenshot-tool-window"))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .relative()
            .bg(Hsla::from(self.theme.gray_1))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .child(body)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(BUTTONS_BOTTOM))
                    .flex()
                    .justify_center()
                    .gap(px(BUTTON_GAP))
                    .child(self.button("screenshot-tool-secondary", secondary, false, cx))
                    .child(self.button("screenshot-tool-primary", primary, true, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::emphasis;

    #[test]
    fn emphasis_strips_the_markers_and_keeps_byte_ranges() {
        let (plain, ranges) =
            emphasis("2.  Open **Keyboard** and **Keyboard Shortcuts...**.");
        assert_eq!(plain, "2.  Open Keyboard and Keyboard Shortcuts....");
        assert_eq!(ranges, vec![9..17, 22..43]);
        assert_eq!(&plain[ranges[0].clone()], "Keyboard");
        let (plain, ranges) = emphasis("3.  「**スクリーンショット**」");
        assert_eq!(&plain[ranges[0].clone()], "スクリーンショット");
        assert_eq!(
            emphasis("4.  Turn off all shortcuts."),
            ("4.  Turn off all shortcuts.".into(), vec![])
        );
    }
}
