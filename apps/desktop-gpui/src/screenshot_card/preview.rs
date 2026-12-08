//! Space over a card: a larger look at the capture in a popover beside the
//! card, pointing at it. It pops in with a slight overshoot and fades out
//! quickly. Space again, Esc, a click on it or elsewhere, or the card going
//! away closes it.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    App, AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled,
    StyledImage as _, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, img,
    point, px, size,
};

use super::{anim, settings::Side};
use crate::platform;

/// The reference's open: a fast rise that passes full and settles.
const OPEN: anim::Bezier = anim::Bezier::new(0.31, 1.44, 0.13, 0.73);
const OPEN_TIME: Duration = Duration::from_millis(290);
const CLOSE_TIME: Duration = Duration::from_millis(75);
/// Space to the popover starting to show.
pub const OPEN_DELAY: Duration = Duration::from_millis(100);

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
    shown_at: Instant,
    closing: Option<Instant>,
    ticker: Option<gpui::Task<()>>,
    /// Drawn empty for a Wayland screenshot, before the window closes.
    pub empty: bool,
    /// On Wayland the desktop may give this window the keyboard, and the
    /// held Esc and Space never reach Cap there; then they arrive here.
    #[cfg(target_os = "linux")]
    keys: Option<gpui::FocusHandle>,
}

impl PreviewView {
    /// How opaque it is at `now`, and whether that is still changing.
    fn level(&self, now: Instant) -> (f32, bool) {
        match self.closing {
            Some(since) => {
                let p = anim::progress(since, now, CLOSE_TIME);
                (1. - anim::EASE_OUT.at(p), p < 1.)
            }
            None => {
                let p = anim::progress(self.shown_at, now, OPEN_TIME);
                (OPEN.at(p).clamp(0., 1.), p < 1.)
            }
        }
    }
}

impl Render for PreviewView {
    #[cfg_attr(not(target_os = "linux"), allow(clippy::let_and_return))]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.empty {
            return div().id("screenshot-card-preview").size_full();
        }
        let (level, moving) = if cx.reduce_motion() {
            (if self.closing.is_some() { 0. } else { 1. }, false)
        } else {
            self.level(Instant::now())
        };
        anim::redraw_while(moving, None, &mut self.ticker, cx);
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
        let root = div()
            .id("screenshot-card-preview")
            .size_full()
            .relative()
            .cursor_pointer()
            .opacity(level)
            .child(panel)
            .child(arrow)
            .on_click(cx.listener(|this, _, _, cx| (this.on_close)(cx)));
        #[cfg(target_os = "linux")]
        if let Some(focus) = &self.keys {
            return root.track_focus(focus).on_key_down(cx.listener(
                |this, event: &gpui::KeyDownEvent, _, cx| {
                    if !super::wayland_keys::closes_preview(&event.keystroke) {
                        return;
                    }
                    cx.stop_propagation();
                    // Recent sits above the preview, so it takes Esc first.
                    if event.is_held
                        || (event.keystroke.key == "escape" && crate::capture_history::escape(cx))
                    {
                        return;
                    }
                    (this.on_close)(cx);
                },
            ));
        }
        root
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
                #[cfg(target_os = "linux")]
                let keys = super::wayland_keys::active().then(|| cx.focus_handle());
                cx.new(|_| PreviewView {
                    image,
                    side,
                    arrow_y,
                    on_close: Box::new(on_close),
                    shown_at: Instant::now(),
                    closing: None,
                    ticker: None,
                    empty: false,
                    #[cfg(target_os = "linux")]
                    keys,
                })
            },
        )
        .map_err(|error| tracing::error!("screenshot preview failed to open: {error:#}"))
        .ok()?;
    #[cfg(target_os = "linux")]
    handle
        .update(cx, |view, window, cx| {
            if let Some(focus) = &view.keys {
                window.focus(focus, cx);
            }
        })
        .ok();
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
    if let Some(native) = &native {
        // Its own fade only; AppKit's would stretch the close.
        platform::set_window_unanimated(native);
    }
    crate::app_windows::remove_popup_window_chrome(native, cx);
    Some(handle)
}

/// Fades it out, then closes it.
pub fn fade_close(handle: WindowHandle<PreviewView>, cx: &mut App) {
    let fading = handle
        .update(cx, |view, _, cx| {
            if view.closing.is_none() {
                view.closing = Some(Instant::now());
                cx.notify();
            }
        })
        .is_ok();
    if !fading {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(CLOSE_TIME).await;
        cx.update(|cx| close(handle, cx));
    })
    .detach();
}

pub fn close(handle: WindowHandle<PreviewView>, cx: &mut App) {
    let image = handle
        .update(cx, |view, window, _| {
            window.remove_window();
            view.image.clone()
        })
        .ok();
    // The full-size image is only ever drawn here: let it go with the window.
    if let Some(image) = image {
        super::evict_images(vec![image], cx);
    }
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

#[cfg(all(test, target_os = "linux"))]
mod wayland_key_tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    /// How many times a preview that has the keyboard asks to close after
    /// `keys` are pressed in it.
    fn closes_after(keys: &str, cx: &mut gpui::TestAppContext) -> u32 {
        let closed = Rc::new(Cell::new(0));
        let count = closed.clone();
        let (_view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            PreviewView {
                image: PathBuf::from("preview.png"),
                side: Side::Left,
                arrow_y: 0.,
                on_close: Box::new(move |_| count.set(count.get() + 1)),
                shown_at: Instant::now(),
                closing: None,
                ticker: None,
                empty: false,
                keys: Some(focus),
            }
        });
        cx.simulate_keystrokes(keys);
        closed.get()
    }

    #[gpui::test]
    fn space_or_esc_closes_a_preview_that_has_the_keyboard(cx: &mut gpui::TestAppContext) {
        assert_eq!(closes_after("space", cx), 1);
        assert_eq!(closes_after("escape", cx), 1);
        for keys in ["ctrl-c", "shift-space", "ctrl-escape", "a", "enter"] {
            assert_eq!(closes_after(keys, cx), 0, "{keys}");
        }
    }
}
