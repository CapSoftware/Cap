//! The small bubble that says what Capture Text did. It floats near the
//! bottom of the display under the pointer, never takes focus or clicks, and
//! goes away on its own.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, Global, IntoElement, ParentElement as _, Render,
    Styled as _, Task, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    px, size, svg,
};

use crate::{app_windows, i18n::tr, platform, theme::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Copied,
    LinkCopied,
    NoText,
    Failed,
}

impl Outcome {
    pub fn message(self) -> &'static str {
        match self {
            Self::Copied => tr::text_capture::toast::copied(),
            Self::LinkCopied => tr::text_capture::toast::link_copied(),
            Self::NoText => tr::text_capture::toast::no_text(),
            Self::Failed => tr::text_capture::toast::failed(),
        }
    }
}

const WIDTH: f32 = 400.;
const HEIGHT: f32 = 72.;
/// Room around the bubble for its shadow.
const INSET: f32 = 16.;
/// How far above the bottom of the work area the bubble sits.
const BOTTOM_OFFSET: f32 = 96.;
const SHOWN_FOR: Duration = Duration::from_millis(1600);

struct ToastWindow {
    handle: WindowHandle<Toast>,
    generation: u64,
}
impl Global for ToastWindow {}

static GENERATION: AtomicU64 = AtomicU64::new(0);

struct Toast {
    outcome: Outcome,
    theme: Theme,
    _dismiss: Task<()>,
}

impl Toast {
    fn new(outcome: Outcome, generation: u64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        // A newer bubble replaces this one and runs its own timer.
        let dismiss = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SHOWN_FOR).await;
            cx.update(|cx| {
                if cx
                    .try_global::<ToastWindow>()
                    .is_some_and(|toast| toast.generation == generation)
                {
                    close(cx);
                }
            });
        });
        Self {
            outcome,
            theme: Theme::for_window(window, cx, false),
            _dismiss: dismiss,
        }
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let icon = match self.outcome {
            Outcome::Copied | Outcome::LinkCopied => svg()
                .path("icons/check.svg")
                .text_color(gpui::rgb(0x22c55e)),
            Outcome::NoText => svg().path("icons/scan-text.svg").text_color(theme.gray_11),
            Outcome::Failed => svg().path("icons/x.svg").text_color(theme.red_11),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(15.))
                    .border_1()
                    .border_color(theme.gray_200_legacy)
                    .bg(theme.gray_1)
                    .shadow(vec![gpui::BoxShadow {
                        color: Theme::with_alpha(gpui::rgb(0x000000), 0.12),
                        offset: point(px(0.), px(4.)),
                        blur_radius: px(14.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .text_size(px(14.))
                    .text_color(theme.gray_12)
                    .child(icon.size(px(16.)).flex_shrink_0())
                    .child(self.outcome.message()),
            )
    }
}

pub fn show(outcome: Outcome, cx: &mut App) {
    close(cx);
    let display = scap_targets::Display::get_containing_cursor();
    let display_id = app_windows::gpui_display_id(display.as_ref(), cx);
    let window_size = size(px(WIDTH), px(HEIGHT));
    let bounds = match app_windows::display_work_area(display.as_ref(), cx) {
        Some(area) => Bounds {
            origin: point(
                area.center().x - px(WIDTH / 2.),
                area.origin.y + area.size.height - px(HEIGHT + BOTTOM_OFFSET - INSET),
            ),
            size: window_size,
        },
        None => Bounds::centered(display_id, window_size, cx),
    };
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Toast::new(outcome, generation, window, cx)),
    );
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!("text capture toast failed to open: {error:#}");
            return;
        }
    };
    cx.set_global(ToastWindow { handle, generation });
    // Out of the way: no clicks, and not in the next capture.
    if let Ok(Some(native)) = handle.update(cx, |_, window, _| platform::native_window(window)) {
        platform::set_window_click_through(&native, true);
        platform::set_window_capture_hidden(&native, true);
    }
}

fn close(cx: &mut App) {
    if let Some(toast) = cx.try_global::<ToastWindow>() {
        let handle = toast.handle;
        cx.remove_global::<ToastWindow>();
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}
