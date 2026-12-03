use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, Global, IntoElement, ParentElement as _, Render,
    Styled as _, Task, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    px, size, svg,
};

use crate::{app_windows, i18n::tr, platform, theme::Theme};

const WIDTH: f32 = 560.;
const HEIGHT: f32 = 72.;
const INSET: f32 = 16.;
const BOTTOM_OFFSET: f32 = 96.;
const SHOWN_FOR: Duration = Duration::from_millis(1600);

struct ToastWindow {
    handle: WindowHandle<Toast>,
    generation: u64,
}
impl Global for ToastWindow {}

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Failed,
    /// A capture made before Vision's model is compiled for this macOS build.
    Initializing,
}

impl Kind {
    fn shown_for(self) -> Duration {
        match self {
            Self::Failed => SHOWN_FOR,
            Self::Initializing => Duration::from_secs(3),
        }
    }
}

struct Toast {
    kind: Kind,
    theme: Theme,
    _dismiss: Task<()>,
}

impl Toast {
    fn new(kind: Kind, generation: u64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        // A newer bubble replaces this one and runs its own timer.
        let dismiss = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(kind.shown_for()).await;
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
            kind,
            theme: Theme::for_window(window, cx, false),
            _dismiss: dismiss,
        }
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let (icon, color, message) = match self.kind {
            Kind::Failed => ("icons/x.svg", theme.red_11, tr::text_capture::toast::failed()),
            Kind::Initializing => (
                "icons/scan-text.svg",
                theme.gray_11,
                tr::text_capture::toast::initializing(),
            ),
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
                    .child(
                        svg()
                            .path(icon)
                            .text_color(color)
                            .size(px(16.))
                            .flex_shrink_0(),
                    )
                    .child(message),
            )
    }
}

pub fn show(kind: Kind, cx: &mut App) {
    tracing::info!(?kind, "text capture notice");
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
        move |window, cx| cx.new(|cx| Toast::new(kind, generation, window, cx)),
    );
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!("text capture toast failed to open: {error:#}");
            return;
        }
    };
    cx.set_global(ToastWindow { handle, generation });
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
