//! The card's tooltips, drawn by the card itself so they can fade out
//! (gpui's own tooltips vanish the moment the pointer leaves). A tooltip is a
//! small click-through window below the pointer: it waits 2.08 s on a
//! control, fades in over 130 ms and out over 490 ms, both on CSS ease, and
//! every control waits again on its own. The window opens a little early,
//! drawn clear, so opening it never holds the fade back.

use std::time::Instant;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Pixels,
    Point, Render, Styled, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div,
    point, px, size,
};

use super::anim;
use crate::{platform, ui};

/// Below the pointer, clear of the arrow.
const OFFSET: (f32, f32) = (0., 21.);
/// Room for the longest label with its key chips; the window is
/// transparent and lets the pointer through.
const WIDTH: f32 = 320.;
const HEIGHT: f32 = 40.;
/// How long the fade out runs.
pub const OUT: std::time::Duration = std::time::Duration::from_millis(490);

pub struct TipView {
    tip: Entity<ui::Tooltip>,
    shown_at: Instant,
    /// When the fade out started and the opacity it started from.
    hidden: Option<(Instant, f32)>,
    /// Drawn empty for a Wayland screenshot, before the window closes.
    pub empty: bool,
    ticker: Option<gpui::Task<()>>,
}

impl TipView {
    fn level(&self, now: Instant) -> f32 {
        match self.hidden {
            Some((since, from)) => from * (1. - anim::EASE.at(anim::progress(since, now, OUT))),
            None => anim::EASE.at(anim::progress(self.shown_at, now, anim::TOOLTIP_IN)),
        }
    }

    pub fn fade_out(&mut self, now: Instant, cx: &mut Context<Self>) {
        if self.hidden.is_none() {
            self.hidden = Some((now, self.level(now)));
            cx.notify();
        }
    }
}

impl Render for TipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.empty {
            return div().size_full();
        }
        let now = Instant::now();
        let level = self.level(now);
        let moving = match self.hidden {
            Some((since, _)) => anim::progress(since, now, OUT) < 1.,
            None => anim::progress(self.shown_at, now, anim::TOOLTIP_IN) < 1.,
        };
        if moving {
            window.request_animation_frame();
        }
        anim::tick_while(moving, &mut self.ticker, cx);
        div()
            .size_full()
            .flex()
            .items_start()
            .justify_start()
            .opacity(level)
            .child(self.tip.clone())
    }
}

/// Where a tooltip for a pointer resting at `pointer` (screen points) goes,
/// kept inside `work_area`.
pub fn bounds_for(pointer: Point<Pixels>, work_area: Bounds<Pixels>) -> Bounds<Pixels> {
    let max_x = work_area.origin.x + work_area.size.width - px(WIDTH);
    let max_y = work_area.origin.y + work_area.size.height - px(HEIGHT);
    Bounds {
        origin: point(
            (pointer.x + px(OFFSET.0)).min(max_x).max(work_area.origin.x),
            (pointer.y + px(OFFSET.1)).min(max_y).max(work_area.origin.y),
        ),
        size: size(px(WIDTH), px(HEIGHT)),
    }
}

pub fn open(
    tip: ui::Tooltip,
    bounds: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
    show_at: Instant,
    cx: &mut App,
) -> Option<WindowHandle<TipView>> {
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
                let tip = cx.new(|_| tip);
                cx.new(|_| TipView {
                    tip,
                    shown_at: show_at,
                    hidden: None,
                    empty: false,
                    ticker: None,
                })
            },
        )
        .map_err(|error| tracing::warn!("screenshot card tooltip failed to open: {error:#}"))
        .ok()?;
    crate::app_windows::keep_out_of_recording(handle, cx);
    let native = handle
        .update(cx, |_, window, _| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: super::overlay_level() + 1,
                    join_all_spaces: true,
                    shadow: false,
                },
            );
            platform::show_window_without_focus(window);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    if let Some(native) = &native {
        // The pointer passes through, so it never leaves the card for it.
        platform::set_window_click_through(native, true);
        platform::set_window_unanimated(native);
    }
    crate::app_windows::remove_popup_window_chrome(native, cx);
    Some(handle)
}

pub fn close(handle: WindowHandle<TipView>, cx: &mut App) {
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
    fn the_tooltip_sits_below_the_pointer_and_stays_on_screen() {
        let tip = bounds_for(point(px(145.), px(600.)), work_area());
        assert_eq!(tip.origin, point(px(145.), px(621.)));
        let corner = bounds_for(point(px(1430.), px(895.)), work_area());
        assert!(corner.origin.x + corner.size.width <= px(1440.));
        assert!(corner.origin.y + corner.size.height <= px(900.));
    }

    #[test]
    fn fade_in_is_quick_and_fade_out_slow() {
        let start = Instant::now();
        let fade_in = anim::progress(start, start + anim::TOOLTIP_IN, anim::TOOLTIP_IN);
        assert_eq!(fade_in, 1.);
        assert!(OUT > anim::TOOLTIP_IN * 3);
        // Clear until it is due.
        assert_eq!(anim::progress(start + anim::TOOLTIP_OPEN_EARLY, start, anim::TOOLTIP_IN), 0.);
    }
}
