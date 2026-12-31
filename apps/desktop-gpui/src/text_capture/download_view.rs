use std::rc::Rc;

use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, px, relative, size, svg,
};

use super::model_files::TOTAL_BYTES;
use crate::i18n::{decimal, tr};
use crate::theme::{LocaleFont as _, Theme, UI_FONT};
use crate::ui::{Button, ButtonSize, ButtonVariant, keyboard_nav};
use crate::{app_windows, platform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Download,
    Apple,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Prompt,
    Installed,
    Downloading(u8),
    Failed,
}

type Handler = dyn Fn(Action, &mut App);

pub(super) struct DownloadView {
    stage: Stage,
    on_action: Option<Rc<Handler>>,
    focus: FocusHandle,
    _keyboard_nav: Subscription,
}

pub(super) fn open(
    cx: &mut App,
    on_action: impl Fn(Action, &mut App) + 'static,
) -> anyhow::Result<WindowHandle<DownloadView>> {
    let display = scap_targets::Display::get_containing_cursor();
    let size = size(px(462.), px(210.));
    let bounds = match app_windows::display_work_area(display.as_ref(), cx) {
        Some(area) => Bounds {
            origin: area.center() - point(size.width / 2., size.height / 2.),
            size,
        },
        None => Bounds::centered(None, size, cx),
    };
    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Cap".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| DownloadView::new(Rc::new(on_action), window, cx)),
    )?;
    handle.update(cx, |_, window, _| {
        platform::apply_panel_behavior(
            window,
            platform::PanelBehavior {
                level: platform::MAIN_WINDOW_LEVEL + 1,
                join_all_spaces: true,
                shadow: true,
            },
        );
        if let Some(native) = platform::native_window(window) {
            platform::set_window_unanimated(&native);
            platform::set_window_capture_hidden(&native, true);
        }
    })?;
    cx.activate(true);
    Ok(handle)
}

pub(super) fn installed(handle: WindowHandle<DownloadView>, cx: &mut App) {
    let _ = handle.update(cx, |view, _, cx| {
        if view.stage == Stage::Prompt {
            view.stage = Stage::Installed;
            cx.notify();
        }
    });
}

pub(super) fn progress(handle: WindowHandle<DownloadView>, percent: u8, cx: &mut App) {
    let _ = handle.update(cx, |view, _, cx| {
        if let Stage::Downloading(current) = &mut view.stage
            && percent > *current
        {
            *current = percent.min(100);
            cx.notify();
        }
    });
}

pub(super) fn failed(handle: WindowHandle<DownloadView>, cx: &mut App) {
    let _ = handle.update(cx, |view, window, cx| {
        if matches!(view.stage, Stage::Downloading(_)) {
            view.stage = Stage::Failed;
            window.focus(&view.focus, cx);
            cx.notify();
        }
    });
}

pub(super) fn close(handle: WindowHandle<DownloadView>, cx: &mut App) -> bool {
    handle
        .update(cx, |view, window, _| {
            if !matches!(view.stage, Stage::Downloading(_)) || view.on_action.take().is_none() {
                return false;
            }
            window.remove_window();
            true
        })
        .unwrap_or(false)
}

impl DownloadView {
    fn new(on_action: Rc<Handler>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = view.update(cx, |view, cx| view.finish(Action::Cancel, cx));
            true
        });
        Self {
            stage: Stage::Prompt,
            on_action: Some(on_action),
            focus,
            _keyboard_nav: keyboard_nav::install(window, cx, |_, _| false),
        }
    }

    fn finish(&mut self, action: Action, cx: &mut App) {
        if let Some(on_action) = self.on_action.take() {
            cx.defer(move |cx| on_action(action, cx));
        }
    }

    fn choose(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_action.is_none()
            || (matches!(self.stage, Stage::Downloading(_)) && action != Action::Cancel)
        {
            return;
        }
        if action != Action::Download {
            window.remove_window();
            self.finish(action, cx);
            return;
        }
        self.stage = Stage::Downloading(0);
        window.focus(&self.focus, cx);
        cx.notify();
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            if let Some(view) = view.upgrade()
                && let Some(on_action) = view.read(cx).on_action.clone()
            {
                on_action(Action::Download, cx);
            }
        });
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            self.choose(Action::Cancel, window, cx);
        }
    }

    fn button(
        theme: &Theme,
        action: Action,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Button {
        let (id, variant) = match action {
            Action::Apple => ("text-reader-apple", ButtonVariant::Gray),
            Action::Cancel => ("text-reader-cancel", ButtonVariant::Gray),
            Action::Download => ("text-reader-download", ButtonVariant::Primary),
        };
        Button::plain(theme, id, variant, ButtonSize::Sm)
            .label(label)
            .exposed()
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() == 1 {
                        view.choose(action, window, cx);
                    }
                }),
            )
    }

    fn progress_bar(theme: &Theme, percent: u8) -> impl IntoElement {
        let label = tr::text_capture::download::percent(percent);
        div()
            .id("text-reader-progress")
            .role(gpui::Role::Status)
            .aria_label(tr::text_capture::download::downloading())
            .aria_value(label.clone())
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .h(px(6.))
                    .rounded_full()
                    .bg(Hsla::from(theme.gray_5))
                    .child(
                        div()
                            .h_full()
                            .w(relative(f32::from(percent) / 100.))
                            .rounded_full()
                            .bg(Hsla::from(theme.blue_9)),
                    ),
            )
            .child(
                div()
                    .w(px(42.))
                    .text_right()
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
    }
}

impl Render for DownloadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_window(window, cx, false);
        let mut buttons = div().flex().justify_end().gap(px(10.));
        let (title, detail) = match self.stage {
            Stage::Downloading(percent) => {
                buttons = buttons.child(Self::button(
                    &theme,
                    Action::Cancel,
                    tr::common::cancel(),
                    cx,
                ));
                (
                    tr::text_capture::download::downloading(),
                    Self::progress_bar(&theme, percent).into_any_element(),
                )
            }
            Stage::Prompt | Stage::Installed | Stage::Failed => {
                let (title, body, primary) = if self.stage == Stage::Failed {
                    (
                        tr::text_capture::download::failed(),
                        tr::text_capture::download::failed_description(),
                        tr::text_capture::download::retry().to_string(),
                    )
                } else if self.stage == Stage::Installed {
                    (
                        tr::text_capture::download::title(),
                        tr::text_capture::download::installed(),
                        tr::text_capture::download::use_installed().to_string(),
                    )
                } else {
                    let mb = decimal(format_args!("{:.1}", TOTAL_BYTES as f64 / 1_000_000.));
                    (
                        tr::text_capture::download::title(),
                        tr::text_capture::download::description(),
                        tr::text_capture::download::download(mb),
                    )
                };
                buttons = buttons
                    .child(Self::button(
                        &theme,
                        Action::Apple,
                        tr::text_capture::download::apple(),
                        cx,
                    ))
                    .child(Self::button(&theme, Action::Download, primary, cx));
                (title, div().child(body).into_any_element())
            }
        };
        div()
            .id("text-reader-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .px(px(22.))
            .pt(px(38.))
            .pb(px(18.))
            .font_family(UI_FONT)
            .locale_font()
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(Hsla::from(theme.gray_11))
            .bg(Hsla::from(theme.gray_1))
            .child(keyboard_nav::pointer_watcher())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Hsla::from(theme.gray_12))
                    .child(svg().path("icons/scan-text.svg").size(px(20.)).flex_none())
                    .child(title),
            )
            .child(div().mt(px(9.)).child(detail))
            .child(
                div()
                    .mt(px(6.))
                    .child(tr::text_capture::download::privacy()),
            )
            .child(div().flex_1())
            .child(buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::AppTheme;
    use gpui::{KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};

    struct Chooser {
        handle: WindowHandle<DownloadView>,
        visual: VisualTestContext,
        actions: flume::Receiver<Action>,
    }

    impl Chooser {
        fn new(cx: &mut TestAppContext, theme: AppTheme) -> Self {
            cx.update(|cx| crate::theme::init(theme, cx));
            let (send, actions) = flume::unbounded();
            let handle = cx.open_window(size(px(462.), px(210.)), move |window, cx| {
                DownloadView::new(
                    Rc::new(move |action, _| send.send(action).unwrap()),
                    window,
                    cx,
                )
            });
            let mut visual = VisualTestContext::from_window(handle.into(), cx);
            visual.update(|window, cx| window.draw(cx).clear());
            Self {
                handle,
                visual,
                actions,
            }
        }

        fn stage(&self) -> Stage {
            self.handle
                .read_with(&self.visual, |view, _| view.stage)
                .unwrap()
        }

        fn press(&mut self, navigation: &str) {
            self.visual.simulate_keystrokes(navigation);
            for _ in 0..2 {
                self.visual.update(|window, cx| {
                    window.simulate_next_frame(cx);
                    window.refresh();
                    window.draw(cx).clear();
                });
            }
            self.visual.simulate_keystrokes("enter");
            self.visual.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
            });
        }

        fn assert_actions(&self, expected: &[Action]) {
            assert_eq!(self.actions.try_iter().collect::<Vec<_>>(), expected);
        }
    }

    #[gpui::test]
    fn the_prompt_waits_for_a_choice_and_apple_never_requests_a_download(cx: &mut TestAppContext) {
        let mut chooser = Chooser::new(cx, AppTheme::Light);
        let handle = chooser.handle;
        assert_eq!(chooser.stage(), Stage::Prompt);
        assert!(!cx.update(|cx| close(handle, cx)));
        chooser.assert_actions(&[]);
        chooser.press("tab");
        chooser.assert_actions(&[Action::Apple]);
        assert!(handle.read_with(cx, |_, _| ()).is_err());
    }

    #[gpui::test]
    fn progress_does_not_go_backwards_and_cancel_wins_over_late_success(cx: &mut TestAppContext) {
        let mut chooser = Chooser::new(cx, AppTheme::Dark);
        let handle = chooser.handle;
        chooser.press("shift-tab");
        assert_eq!(chooser.stage(), Stage::Downloading(0));
        cx.update(|cx| {
            progress(handle, 63, cx);
            progress(handle, 42, cx);
            installed(handle, cx);
        });
        assert_eq!(chooser.stage(), Stage::Downloading(63));
        chooser.press("tab");
        cx.update(|cx| {
            progress(handle, 100, cx);
            failed(handle, cx);
            assert!(!close(handle, cx));
        });
        chooser.assert_actions(&[Action::Download, Action::Cancel]);
        assert!(handle.read_with(cx, |_, _| ()).is_err());
    }

    #[gpui::test]
    fn a_failure_allows_retry_or_apple_and_rejects_late_progress(cx: &mut TestAppContext) {
        let mut chooser = Chooser::new(cx, AppTheme::Light);
        let handle = chooser.handle;
        chooser.press("shift-tab");
        cx.update(|cx| {
            progress(handle, 80, cx);
            failed(handle, cx);
            progress(handle, 99, cx);
            assert!(!close(handle, cx));
        });
        assert_eq!(chooser.stage(), Stage::Failed);
        chooser.press("shift-tab");
        assert_eq!(chooser.stage(), Stage::Downloading(0));
        cx.update(|cx| failed(handle, cx));
        chooser.press("tab");
        chooser.assert_actions(&[Action::Download, Action::Download, Action::Apple]);
        assert!(handle.read_with(cx, |_, _| ()).is_err());
    }

    #[gpui::test]
    fn escape_dismisses_the_prompt_without_a_choice(cx: &mut TestAppContext) {
        let mut chooser = Chooser::new(cx, AppTheme::Light);
        chooser.visual.simulate_keystrokes("escape");
        chooser.assert_actions(&[Action::Cancel]);
        assert!(chooser.handle.read_with(cx, |_, _| ()).is_err());
    }

    #[gpui::test]
    fn a_native_close_rejects_success_before_the_window_disappears(cx: &mut TestAppContext) {
        let mut chooser = Chooser::new(cx, AppTheme::Dark);
        chooser.press("shift-tab");
        assert!(chooser.visual.simulate_close());
        assert!(!cx.update(|cx| close(chooser.handle, cx)));
        assert!(chooser.visual.simulate_close());
        chooser.assert_actions(&[Action::Download, Action::Cancel]);
    }

    #[gpui::test]
    fn a_verified_model_finishes_once_without_sending_cancel(cx: &mut TestAppContext) {
        let mut chooser = Chooser::new(cx, AppTheme::Dark);
        let handle = chooser.handle;
        cx.update(|cx| installed(handle, cx));
        assert_eq!(chooser.stage(), Stage::Installed);
        chooser.assert_actions(&[]);
        chooser.press("shift-tab");
        assert_eq!(chooser.stage(), Stage::Downloading(0));
        assert!(cx.update(|cx| close(handle, cx)));
        assert!(!cx.update(|cx| close(handle, cx)));
        chooser.assert_actions(&[Action::Download]);
        assert!(handle.read_with(cx, |_, _| ()).is_err());
    }

    #[gpui::test]
    fn immediate_cancel_drops_a_queued_download_request(cx: &mut TestAppContext) {
        let chooser = Chooser::new(cx, AppTheme::Light);
        chooser
            .handle
            .update(cx, |view, window, cx| {
                view.choose(Action::Download, window, cx);
                view.choose(Action::Cancel, window, cx);
            })
            .unwrap();
        chooser.assert_actions(&[Action::Cancel]);
        assert!(!cx.update(|cx| close(chooser.handle, cx)));
    }
}
