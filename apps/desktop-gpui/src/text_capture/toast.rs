//! The bubble Copy Text from Screen answers with, next to the selection it
//! read: what went on the clipboard, that nothing was found there, or that
//! recognition is getting ready.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    App, AppContext as _, Bounds, Context, Global, Hsla, IntoElement, ParentElement as _, Pixels,
    Point, Render, Size, Styled as _, Task, Window, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, point, px, size, svg,
};

use crate::theme::{LocaleFont as _, Theme, UI_FONT};
use crate::{app_windows, i18n::tr, platform};

const PILL_HEIGHT: f32 = 40.;
/// Room around the pill for its shadow.
const MARGIN: f32 = 8.;
const PAD_X: f32 = 14.;
const ICON: f32 = 16.;
const ICON_GAP: f32 = 8.;
const FONT_SIZE: f32 = 14.;
const MAX_TEXT_WIDTH: f32 = 520.;
/// Between the selection and the pill.
const GAP: f32 = 10.;
/// From the bottom of the work area, when there is no selection to sit by.
const BOTTOM_OFFSET: f32 = 96.;

struct ToastWindow {
    handle: WindowHandle<Toast>,
    generation: u64,
}
impl Global for ToastWindow {}

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A capture made before Vision's model is compiled for this macOS build.
    Initializing,
    /// No text in the selection, or recognition failed.
    NothingFound,
    /// The clipboard would not take the result.
    ClipboardFailed,
    Copied {
        words: usize,
    },
    CopiedLink,
}

impl Kind {
    fn shown_for(&self) -> Duration {
        match self {
            Self::Initializing => Duration::from_secs(3),
            Self::NothingFound | Self::ClipboardFailed => Duration::from_millis(1800),
            Self::Copied { .. } | Self::CopiedLink => Duration::from_millis(2400),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Initializing => tr::text_capture::toast::initializing().to_string(),
            Self::NothingFound => tr::text_capture::toast::failed().to_string(),
            Self::ClipboardFailed => tr::dialog::clipboard::unavailable().to_string(),
            Self::Copied { words } => tr::text_capture::toast::copied_words(*words),
            Self::CopiedLink => tr::text_capture::toast::copied_link().to_string(),
        }
    }

    fn icon(&self, theme: &Theme) -> (&'static str, Hsla) {
        match self {
            Self::Initializing | Self::NothingFound => {
                ("icons/scan-text.svg", theme.gray_11.into())
            }
            Self::ClipboardFailed => ("icons/x.svg", theme.red_11.into()),
            Self::Copied { .. } => ("icons/check.svg", theme.blue_9.into()),
            Self::CopiedLink => ("icons/link.svg", theme.blue_9.into()),
        }
    }
}

/// Where the selection was, so the bubble shows up where the user looked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    selection: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
}

impl Anchor {
    pub fn for_target(target: &ScreenCaptureTarget, cx: &App) -> Option<Self> {
        let ScreenCaptureTarget::Area { screen, .. } = target else {
            return None;
        };
        let display = scap_targets::Display::from_id(screen)?;
        Some(Self {
            selection: app_windows::area_selection_bounds(target, cx)?,
            work_area: app_windows::display_work_area(Some(&display), cx)?,
            display_id: app_windows::gpui_display_id(Some(&display), cx),
        })
    }
}

/// The pill's top-left: centred under the selection, above it when there is
/// no room below, inside its bottom edge when it fills the screen, and always
/// inside the work area.
pub(super) fn place(
    selection: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    pill: Size<Pixels>,
) -> Point<Pixels> {
    let (width, height) = (f32::from(pill.width), f32::from(pill.height));
    let (top, bottom) = (f32::from(work_area.top()), f32::from(work_area.bottom()));
    let (left, right) = (f32::from(work_area.left()), f32::from(work_area.right()));
    let below = f32::from(selection.bottom()) + GAP;
    let above = f32::from(selection.top()) - GAP - height;
    let y = if below + height <= bottom {
        below
    } else if above >= top {
        above
    } else {
        f32::from(selection.bottom()) - GAP - height
    };
    let y = y.min(bottom - height).max(top);
    let x = f32::from(selection.center().x) - width / 2.;
    let x = x.min(right - width).max(left);
    point(px(x), px(y))
}

fn text_width(text: &str, cx: &App) -> f32 {
    let system = cx.text_system();
    let font = system.resolve_font(&gpui::font(UI_FONT));
    text.chars()
        .map(|c| {
            system
                .advance(font, px(FONT_SIZE), c)
                .map(|advance| f32::from(advance.width))
                .unwrap_or(FONT_SIZE)
        })
        .sum()
}

fn pill_size(message: &str, cx: &App) -> Size<Pixels> {
    let text = text_width(message, cx).ceil().min(MAX_TEXT_WIDTH);
    size(
        px(PAD_X * 2. + ICON + ICON_GAP + text + 2.),
        px(PILL_HEIGHT),
    )
}

struct Toast {
    kind: Kind,
    message: String,
    theme: Theme,
    _dismiss: Task<()>,
}

impl Toast {
    fn new(
        kind: Kind,
        message: String,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::theme::bind_window(window, cx);
        let shown_for = kind.shown_for();
        // A newer bubble replaces this one and runs its own timer.
        let dismiss = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(shown_for).await;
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
            message,
            theme: Theme::for_window(window, cx, false),
            _dismiss: dismiss,
        }
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let (icon, color) = self.kind.icon(&theme);
        div()
            .size_full()
            .p(px(MARGIN))
            .font_family(UI_FONT)
            .locale_font()
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(ICON_GAP))
                    .px(px(PAD_X))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.gray_200_legacy)
                    .bg(theme.gray_1)
                    .shadow(vec![gpui::BoxShadow {
                        color: Theme::with_alpha(gpui::rgb(0x000000), 0.12),
                        offset: point(px(0.), px(4.)),
                        blur_radius: px(MARGIN),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .text_size(px(FONT_SIZE))
                    .text_color(theme.gray_12)
                    .child(
                        svg()
                            .path(icon)
                            .text_color(color)
                            .size(px(ICON))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.message.clone()),
                    ),
            )
    }
}

pub fn show(kind: Kind, anchor: Option<Anchor>, cx: &mut App) {
    tracing::info!(?kind, anchored = anchor.is_some(), "text capture notice");
    close(cx);
    let message = kind.message();
    let pill = pill_size(&message, cx);
    let (origin, display_id) = match anchor {
        Some(anchor) => (
            Some(place(anchor.selection, anchor.work_area, pill)),
            anchor.display_id,
        ),
        None => {
            let display = scap_targets::Display::get_containing_cursor();
            let origin = app_windows::display_work_area(display.as_ref(), cx).map(|area| {
                point(
                    area.center().x - pill.width / 2.,
                    area.bottom() - px(BOTTOM_OFFSET) - pill.height,
                )
            });
            (origin, app_windows::gpui_display_id(display.as_ref(), cx))
        }
    };
    let window_size = size(pill.width + px(MARGIN * 2.), pill.height + px(MARGIN * 2.));
    let bounds = match origin {
        Some(origin) => Bounds {
            origin: point(origin.x - px(MARGIN), origin.y - px(MARGIN)),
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
        move |window, cx| cx.new(|cx| Toast::new(kind, message, generation, window, cx)),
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
