//! Space over a card: a larger look at the capture in a popover beside the
//! card, pointing at it. Space again, a click on it, or the card going away
//! closes it.

use std::path::PathBuf;

use gpui::{
    App, AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled,
    StyledImage as _, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, img,
    point, px, size,
};

use super::settings::Side;
use crate::platform;

pub const WIDTH: f32 = 386.;
pub const HEIGHT: f32 = 276.;
/// Space between the card and the popover's arrow tip.
const GAP: f32 = 4.;
const ARROW: f32 = 10.;
const RADIUS: f32 = 12.;

/// Where the popover goes for a card at `card` (screen bounds): beside it,
/// on the side away from the screen edge, centred on it and kept inside the
/// work area.
pub fn bounds_for(card: Bounds<Pixels>, side: Side, work_area: Bounds<Pixels>) -> Bounds<Pixels> {
    let width = px(WIDTH + ARROW);
    let height = px(HEIGHT);
    let left = match side {
        Side::Left => card.origin.x + card.size.width + px(GAP),
        Side::Right => card.origin.x - px(GAP) - width,
    };
    let top = card.origin.y + card.size.height / 2. - height / 2.;
    let max_top = work_area.origin.y + work_area.size.height - height;
    Bounds {
        origin: point(left, top.min(max_top).max(work_area.origin.y)),
        size: size(width, height),
    }
}

pub struct PreviewView {
    image: PathBuf,
    side: Side,
    /// The card's centre, from the top of this window, for the arrow.
    arrow_y: f32,
    on_close: Box<dyn Fn(&mut App)>,
    /// Drawn empty for a Wayland screenshot, before the window closes.
    pub empty: bool,
}

impl Render for PreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.empty {
            return div().id("screenshot-card-preview").size_full();
        }
        let arrow_top = (self.arrow_y - ARROW).clamp(RADIUS, HEIGHT - RADIUS - ARROW * 2.);
        let arrow = div()
            .absolute()
            .top(px(arrow_top))
            .w(px(ARROW))
            .h(px(ARROW * 2.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                gpui::svg()
                    .path(match self.side {
                        Side::Left => "icons/popover-arrow-left.svg",
                        Side::Right => "icons/popover-arrow-right.svg",
                    })
                    .w(px(ARROW))
                    .h(px(ARROW * 2.))
                    .text_color(gpui::white()),
            );
        let arrow = match self.side {
            Side::Left => arrow.left_0(),
            Side::Right => arrow.right_0(),
        };
        let panel = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(WIDTH))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(gpui::black().opacity(0.85))
            .bg(gpui::white())
            .overflow_hidden()
            .child(
                img(self.image.clone())
                    .size_full()
                    .rounded(px(RADIUS - 1.))
                    .object_fit(ObjectFit::Contain),
            );
        let panel = match self.side {
            Side::Left => panel.left(px(ARROW)),
            Side::Right => panel.left_0(),
        };
        div()
            .id("screenshot-card-preview")
            .size_full()
            .relative()
            .cursor_pointer()
            .child(panel)
            .child(arrow)
            .on_click(cx.listener(|this, _, _, cx| (this.on_close)(cx)))
    }
}

pub fn open(
    image: PathBuf,
    side: Side,
    bounds: Bounds<Pixels>,
    card_center_y: Pixels,
    display_id: Option<gpui::DisplayId>,
    on_close: impl Fn(&mut App) + 'static,
    cx: &mut App,
) -> Option<WindowHandle<PreviewView>> {
    let arrow_y = f32::from(card_center_y - bounds.origin.y);
    let handle = cx
        .open_window(
            WindowOptions {
                #[cfg(target_os = "linux")]
                app_id: Some(crate::app_windows::app_id().into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| PreviewView {
                    image,
                    side,
                    arrow_y,
                    on_close: Box::new(on_close),
                    empty: false,
                })
            },
        )
        .map_err(|error| tracing::error!("screenshot preview failed to open: {error:#}"))
        .ok()?;
    let native = handle
        .update(cx, |_, window, _| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: super::overlay_level(),
                    join_all_spaces: true,
                    shadow: true,
                },
            );
            platform::show_window_without_focus(window);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    crate::app_windows::remove_popup_window_chrome(native, cx);
    Some(handle)
}

pub fn close(handle: WindowHandle<PreviewView>, cx: &mut App) {
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work_area() -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(875.)),
        }
    }

    #[test]
    fn the_popover_sits_beside_the_card_away_from_the_edge() {
        let card = Bounds {
            origin: point(px(40.), px(649.)),
            size: size(px(210.), px(150.)),
        };
        let left = bounds_for(card, Side::Left, work_area());
        assert_eq!(left.origin.x, px(250. + GAP));
        assert_eq!(left.size, size(px(WIDTH + ARROW), px(HEIGHT)));
        assert_eq!(left.origin.y + left.size.height / 2., px(649. + 75.));

        let right_card = Bounds {
            origin: point(px(1190.), px(649.)),
            size: size(px(210.), px(150.)),
        };
        let right = bounds_for(right_card, Side::Right, work_area());
        assert_eq!(right.origin.x + right.size.width, px(1190. - GAP));
    }

    #[test]
    fn the_popover_stays_on_screen() {
        let low = Bounds {
            origin: point(px(40.), px(860.)),
            size: size(px(210.), px(40.)),
        };
        let bounds = bounds_for(low, Side::Left, work_area());
        assert!(bounds.origin.y + bounds.size.height <= px(900.));
        let high = Bounds {
            origin: point(px(40.), px(0.)),
            size: size(px(210.), px(40.)),
        };
        assert_eq!(bounds_for(high, Side::Left, work_area()).origin.y, px(25.));
    }
}
