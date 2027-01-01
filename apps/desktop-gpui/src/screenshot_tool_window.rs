//! "Use Cap for screenshots?": one card with two live checks. Turning off the
//! macOS screenshot shortcuts ticks itself when macOS lets go of the keys, and
//! screen access is the same permission recording uses, so it is never asked
//! twice. Use Cap takes ⇧⌘3 and ⇧⌘4 once the keys are free, opening the
//! keyboard shortcuts pane first when they are not. Opened from Settings ›
//! Shortcuts and from onboarding; the logic lives in `screenshot_shortcuts`.

use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, FontWeight, Global, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, canvas, div, prelude::FluentBuilder, px, size, svg,
};

use crate::i18n::tr;
use crate::permissions::OSPermission;
use crate::screenshot_shortcuts;
use crate::theme::{LocaleFont as _, Theme};

pub const WIDTH: f32 = 460.;
/// The opening height; the card then fits its content, which grows with
/// longer translations.
pub const HEIGHT: f32 = 310.;
/// Between the last check and the buttons.
const SECTION_GAP: f32 = 20.;
const LOGIN_ROW: f32 = 48.;

fn opening_height(login_row: bool) -> f32 {
    if login_row {
        HEIGHT + LOGIN_ROW
    } else {
        HEIGHT
    }
}

const BUTTON_WIDTH: f32 = 120.;
const BUTTON_HEIGHT: f32 = 32.;
const BUTTON_GAP: f32 = 12.;
/// How often the card looks at the macOS shortcuts and screen access.
const POLL: Duration = Duration::from_secs(1);
const ALL_IN_ONE_GRACE: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// From Settings › Shortcuts: the card asks, "Not Now" declines.
    Intro,
    /// From onboarding and the settings notice: "Later" leaves it for now.
    Steps,
}

struct ToolWindow(Option<WindowHandle<ScreenshotToolWindow>>);

impl Global for ToolWindow {}

pub struct ScreenshotToolWindow {
    theme: Theme,
    page: Page,
    focus: FocusHandle,
    checking: bool,
    /// Whether finishing takes ⇧⌘3 and ⇧⌘4. The settings notice opens the
    /// card only to turn the macOS keys off, so it leaves bindings be.
    assigns: bool,
    /// Use Cap was pressed while macOS still had the keys: the pane is open,
    /// and the card finishes by itself once they are free.
    waiting: bool,
    free_since: Option<Instant>,
    keys_free: Option<bool>,
    screen_allowed: Option<bool>,
    /// One sender per caller waiting on this window; dropped when it goes.
    closed: Vec<flume::Sender<()>>,
    _poll: Task<()>,
}

/// Open the card, or bring an open one forward. The task ends when the flow
/// is over, so a caller can re-read the shortcuts.
pub fn open(page: Page, assigns: bool, cx: &mut App) -> Task<()> {
    let login_row = assigns && crate::login_item::offer_box();
    if login_row {
        crate::login_item::show_choice();
    }
    let (closed, on_close) = flume::bounded::<()>(1);
    // An open card takes on the stronger request: the setup flow assigns even
    // if the card was opened only to turn the macOS keys off.
    if let Some(handle) = cx.try_global::<ToolWindow>().and_then(|tool| tool.0)
        && handle
            .update(cx, |view, window, cx| {
                // The setup flow adds the Open at login row to a card opened
                // only to turn the macOS keys off: make room for it.
                if login_row && !view.assigns {
                    let height = window.viewport_size().height + px(LOGIN_ROW);
                    window.resize(size(px(WIDTH), height));
                }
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
    let bounds = Bounds::centered(None, size(px(WIDTH), px(opening_height(login_row))), cx);
    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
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
        move |window, cx| cx.new(|cx| ScreenshotToolWindow::new(page, assigns, closed, window, cx)),
    );
    match handle {
        Ok(handle) => {
            cx.set_global(ToolWindow(Some(handle)));
            handle
                .update(cx, |view, window, cx| {
                    set_level(window, crate::platform::MAIN_WINDOW_LEVEL + 1);
                    window.focus(&view.focus, cx)
                })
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

/// Above Cap's main window, which floats over normal windows, so the card
/// is never opened behind it.
fn set_level(window: &Window, level: isize) {
    crate::platform::apply_panel_behavior(
        window,
        crate::platform::PanelBehavior {
            level,
            join_all_spaces: false,
            shadow: true,
        },
    );
}

/// The card steps down to a normal window so System Settings opens over it.
fn open_shortcuts_pane(window: &Window, cx: &mut App) {
    set_level(window, 0);
    cx.open_url(screenshot_shortcuts::KEYBOARD_SETTINGS_URL);
}

/// The open card opens the keyboard shortcuts pane and finishes by itself
/// once macOS lets go of the keys.
pub fn wait_for_keys(cx: &mut App) {
    if let Some(handle) = cx.try_global::<ToolWindow>().and_then(|tool| tool.0) {
        handle
            .update(cx, |view, window, cx| {
                view.waiting = true;
                open_shortcuts_pane(window, cx);
                cx.notify();
            })
            .ok();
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
            crate::login_item::take_choice();
            cx.defer(|cx| {
                if cx.has_global::<ToolWindow>() {
                    cx.global_mut::<ToolWindow>().0 = None;
                }
            });
            true
        });
        crate::theme::bind_window(window, cx);
        let poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(read) = this.update(cx, |_, cx| screenshot_shortcuts::read_owned_task(cx))
                else {
                    break;
                };
                let owned = read.await;
                let free = screenshot_shortcuts::keys_free(&owned);
                let screen = cx
                    .background_executor()
                    .spawn(async { crate::permissions::granted_now(OSPermission::ScreenRecording) })
                    .await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let changed =
                        this.keys_free != Some(free) || this.screen_allowed != Some(screen);
                    this.keys_free = Some(free);
                    this.screen_allowed = Some(screen);
                    if changed {
                        tracing::info!(keys_free = free, screen, "screenshot tool checks");
                        cx.notify();
                    }
                    if free && this.waiting {
                        let since = *this.free_since.get_or_insert_with(Instant::now);
                        if !this.assigns
                            || since.elapsed() >= ALL_IN_ONE_GRACE
                            || !screenshot_shortcuts::waits_for_all_in_one_key(&owned, cx)
                        {
                            this.finish(window, cx);
                        }
                    } else {
                        this.free_since = None;
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self {
            theme: Theme::for_window(window, cx, false),
            page,
            focus: cx.focus_handle(),
            checking: false,
            assigns,
            waiting: false,
            free_since: None,
            keys_free: None,
            screen_allowed: None,
            closed: vec![closed],
            _poll: poll,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.has_global::<ToolWindow>() {
            cx.global_mut::<ToolWindow>().0 = None;
        }
        crate::login_item::take_choice();
        self.closed.clear();
        window.remove_window();
    }

    /// The keys are free: take them (and offer ⇧⌘5), then close.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.waiting = false;
        let closed = std::mem::take(&mut self.closed);
        // Read, not taken: the box stays as ticked while the ⇧⌘5 question is
        // up, and closing the card clears it.
        let open_at_login = crate::login_item::peek_choice();
        if !self.assigns {
            self.close(window, cx);
            drop(closed);
            return;
        }
        if !screenshot_shortcuts::assign_system_defaults(cx) {
            self.close(window, cx);
            screenshot_shortcuts::after_keys_taken(open_at_login, cx);
            drop(closed);
            return;
        }
        // The card stepped down for System Settings; the ⇧⌘5 question sits
        // on it, so it comes back above before asking.
        set_level(window, crate::platform::MAIN_WINDOW_LEVEL + 1);
        window.activate_window();
        cx.activate(true);
        let answered = screenshot_shortcuts::ask_all_in_one(Some(&*window));
        cx.spawn_in(window, async move |this, cx| {
            let yes = answered.recv_async().await.unwrap_or(false);
            this.update_in(cx, |this, window, cx| {
                if yes {
                    screenshot_shortcuts::assign_all_in_one(cx);
                }
                this.close(window, cx);
                screenshot_shortcuts::after_keys_taken(open_at_login, cx);
            })
            .ok();
            drop(closed);
        })
        .detach();
    }

    /// Use Cap: finish if macOS has let go of the keys; otherwise open the
    /// keyboard shortcuts pane and finish when it does. Pressed again while
    /// waiting, it says the macOS shortcuts are still on.
    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        let waiting = self.waiting;
        let read = screenshot_shortcuts::read_owned_task(cx);
        cx.spawn_in(window, async move |this, cx| {
            let free = screenshot_shortcuts::keys_free(&read.await);
            let next = screenshot_shortcuts::after_check(waiting, free);
            if next == screenshot_shortcuts::AfterCheck::Warn {
                screenshot_shortcuts::warn_not_disabled();
            }
            this.update_in(cx, |this, window, cx| {
                this.checking = false;
                this.keys_free = Some(free);
                match next {
                    screenshot_shortcuts::AfterCheck::TakeKeys => this.finish(window, cx),
                    screenshot_shortcuts::AfterCheck::ShowSteps => {
                        this.waiting = true;
                        open_shortcuts_pane(window, cx);
                        cx.notify();
                    }
                    screenshot_shortcuts::AfterCheck::Warn => cx.notify(),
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

    /// One check: a ring that fills with a tick when it is done, the label,
    /// and on the right either the done word or the action that does it.
    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        done: Option<bool>,
        done_label: &'static str,
        action: &'static str,
        on_action: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let ticked = done == Some(true);
        let accent = Hsla::from(theme.blue_9);
        div()
            .id(id)
            .w_full()
            .min_h(px(48.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(12.))
            .bg(Hsla::from(theme.gray_3))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(22.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(ticked, |el| el.bg(accent))
                    .when(!ticked, |el| {
                        el.border(px(1.5)).border_color(Hsla::from(theme.gray_7))
                    })
                    .when(ticked, |el| {
                        el.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(13.))
                                .text_color(gpui::white()),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(px(17.))
                    .text_color(Hsla::from(theme.gray_12))
                    .child(label),
            )
            .child(match done {
                Some(true) => div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(accent)
                    .child(done_label)
                    .into_any_element(),
                Some(false) => div()
                    .id(SharedString::from(format!("{id}-action")))
                    .flex_shrink_0()
                    .h(px(26.))
                    .px(px(11.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .bg(Hsla::from(theme.gray_1))
                    .border_1()
                    .border_color(Hsla::from(theme.gray_6))
                    .hover(|el| el.bg(Hsla::from(theme.gray_2)))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Hsla::from(theme.gray_12))
                    .child(action)
                    .on_click(cx.listener(move |this, _, window, cx| on_action(this, window, cx)))
                    .into_any_element(),
                None => div().into_any_element(),
            })
            .into_any_element()
    }

    fn open_at_login_box(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let on = crate::login_item::choice();
        let accent = Hsla::from(theme.blue_9);
        div()
            .id("screenshot-tool-open-at-login")
            .w_full()
            .min_h(px(40.))
            .px(px(14.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(12.))
            .cursor_pointer()
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(18.))
                    .mx(px(2.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |el| el.bg(accent))
                    .when(!on, |el| {
                        el.border(px(1.5)).border_color(Hsla::from(theme.gray_7))
                    })
                    .when(on, |el| {
                        el.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(12.))
                                .text_color(gpui::white()),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(px(17.))
                    .text_color(Hsla::from(theme.gray_12))
                    .child(tr::login_item::with_keys()),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                crate::login_item::set_choice(!on);
                cx.notify();
            }))
            .into_any_element()
    }

    fn open_shortcuts_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        open_shortcuts_pane(window, cx);
    }

    /// The same choice onboarding makes: macOS's own prompt while it can still
    /// grant access, otherwise System Settings with the guide (after a denial,
    /// and always from macOS 27.3). The card's poll ticks the row once it lands.
    fn allow_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let permission = OSPermission::ScreenRecording;
        let state = crate::permissions_ui::PermissionsState::initial();
        match state.action(permission) {
            Some(crate::permissions_ui::RowAction::Request) => {
                crate::permissions::request_permission(permission)
            }
            Some(crate::permissions_ui::RowAction::OpenSettings) => {
                set_level(window, 0);
                crate::permissions::open_permission_settings(permission);
                cx.defer(move |cx| crate::permission_guide::start(permission, cx));
            }
            None => {}
        }
    }
}

impl Render for ScreenshotToolWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme.refresh(window, cx, false);
        let theme = self.theme;
        let secondary = match self.page {
            Page::Intro => tr::shot_entry::defaults::intro_cancel(),
            Page::Steps => tr::shot_entry::defaults::later(),
        };
        let shortcuts = self.check(
            "screenshot-tool-shortcuts",
            tr::shot_entry::card::shortcuts(),
            self.keys_free,
            tr::shot_entry::defaults::done(),
            tr::shot_entry::card::open_settings(),
            Self::open_shortcuts_pane,
            cx,
        );
        let screen = self.check(
            "screenshot-tool-screen",
            tr::shot_entry::card::screen(),
            self.screen_allowed,
            tr::shot_entry::card::allowed(),
            tr::shot_entry::card::allow(),
            Self::allow_screen,
            cx,
        );
        div()
            .id(SharedString::from("screenshot-tool-window"))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .px(px(28.))
            .pt(px(52.))
            .pb(px(22.))
            .gap(px(8.))
            .bg(Hsla::from(theme.gray_1))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .child(
                div()
                    .text_size(px(20.))
                    .line_height(px(26.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(Hsla::from(theme.gray_12))
                    .child(tr::shot_entry::defaults::intro_title()),
            )
            .child(
                div()
                    .mb(px(10.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(Hsla::from(theme.gray_11))
                    .child(tr::shot_entry::defaults::intro_message()),
            )
            .child(shortcuts)
            .child(screen)
            .children(
                (self.assigns && crate::login_item::offer_box())
                    .then(|| self.open_at_login_box(cx)),
            )
            .child(
                div()
                    .mt(px(SECTION_GAP - 8.))
                    .flex()
                    .justify_end()
                    .gap(px(BUTTON_GAP))
                    .child(self.button("screenshot-tool-secondary", secondary, false, cx))
                    .child(self.button(
                        "screenshot-tool-primary",
                        tr::shot_entry::defaults::intro_accept(),
                        true,
                        cx,
                    )),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    |bounds, _, window, _| fit_height(bounds.size.height, window),
                )
                .absolute()
                .inset_0(),
            )
    }
}

/// The window takes the laid-out height of the card, so there is no empty
/// band under the buttons and a longer translation is never cut off.
fn fit_height(height: gpui::Pixels, window: &mut Window) {
    if (window.viewport_size().height - height).abs() <= px(1.) {
        return;
    }
    window.on_next_frame(move |window, _| window.resize(size(px(WIDTH), height)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_row_gets_its_own_room() {
        assert_eq!(opening_height(false), HEIGHT);
        assert_eq!(opening_height(true), HEIGHT + LOGIN_ROW);
    }
}
