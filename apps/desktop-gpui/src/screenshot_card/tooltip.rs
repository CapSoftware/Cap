//! The card's tooltips, drawn by the card itself so they can fade out
//! (gpui's own tooltips vanish the moment the pointer leaves). A tooltip is a
//! small click-through window below the pointer: it waits 2.08 s on a
//! control, fades in over 130 ms and out over 490 ms, both on CSS ease, and
//! every control waits again on its own. The window opens a little early,
//! drawn clear, so opening it never holds the fade back.
//!
//! The same windows carry the key row: what a hovered card answers to,
//! beside the card, for as long as the pointer is on it.

use std::time::Instant;

use gpui::{
    AnyView, App, AppContext as _, Bounds, Context, FontWeight, IntoElement,
    ParentElement as _, Pixels, Point, Render, Styled, Window, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, point, prelude::FluentBuilder as _, px, size,
};

use super::{anim, hover_keys::Key, settings::Side};
use crate::{i18n::tr, platform, theme::Theme, ui};

/// Below the pointer, clear of the arrow.
const OFFSET: (f32, f32) = (0., 21.);
/// Room for the longest label with its key chips; the window is
/// transparent and lets the pointer through.
const WIDTH: f32 = 320.;
const HEIGHT: f32 = 40.;
/// How long the fade out runs.
pub const OUT: std::time::Duration = std::time::Duration::from_millis(490);

pub struct TipView {
    content: AnyView,
    /// Drawn against the window's right edge (a key row left of a stack on
    /// the right), not its left.
    align_end: bool,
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.empty {
            return div().size_full();
        }
        let now = Instant::now();
        let level = self.level(now);
        let moving = match self.hidden {
            Some((since, _)) => anim::progress(since, now, OUT) < 1.,
            None => anim::progress(self.shown_at, now, anim::TOOLTIP_IN) < 1.,
        };
        anim::redraw_while(moving, None, &mut self.ticker, cx);
        div()
            .size_full()
            .flex()
            .items_start()
            .when(self.align_end, |this| this.justify_end())
            .when(!self.align_end, |this| this.justify_start())
            .opacity(level)
            .child(self.content.clone())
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

/// How wide the key row's window is: room for the longest translation. The
/// window is clear and lets the pointer through, so the room it does not use
/// costs nothing.
const KEY_ROW_WIDTH: f32 = 580.;
const KEY_ROW_HEIGHT: f32 = 32.;
/// Between the card and the key row.
const KEY_ROW_GAP: f32 = 10.;

/// Where the key row for a card at `card` (screen bounds) goes: beside it on
/// the side away from the screen edge, level with its bottom, inside
/// `work_area`. The second value says to draw it against the window's right
/// edge (the stack is on the right).
pub fn key_row_bounds(
    card: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    side: Side,
) -> (Bounds<Pixels>, bool) {
    let x = match side {
        Side::Left => card.origin.x + card.size.width + px(KEY_ROW_GAP),
        Side::Right => card.origin.x - px(KEY_ROW_GAP) - px(KEY_ROW_WIDTH),
    };
    let max_x = work_area.origin.x + work_area.size.width - px(KEY_ROW_WIDTH);
    let y = card.origin.y + card.size.height - px(KEY_ROW_HEIGHT);
    let max_y = work_area.origin.y + work_area.size.height - px(KEY_ROW_HEIGHT);
    (
        Bounds {
            origin: point(
                x.min(max_x).max(work_area.origin.x),
                y.min(max_y).max(work_area.origin.y),
            ),
            size: size(px(KEY_ROW_WIDTH), px(KEY_ROW_HEIGHT)),
        },
        side == Side::Right,
    )
}

/// The keys a hovered card answers to: Space previews, copy, save, and on
/// macOS the swipe that hides the stack (only a trackpad's swipe reaches the
/// card there).
pub struct KeyRow {
    theme: Theme,
}

impl KeyRow {
    pub fn new(theme: Theme) -> Self {
        Self { theme }
    }
}

/// One key or combination as its chip reads: "⌘C" on macOS, "Ctrl+C"
/// elsewhere, "Space" as the word.
fn chip_text(keys: &[&str]) -> String {
    let joiner = if cfg!(target_os = "macos") { "" } else { "+" };
    keys.iter()
        .map(|key| {
            if key.eq_ignore_ascii_case("space") {
                (*key).to_string()
            } else {
                ui::kbd_symbol(key).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(joiner)
}

impl Render for KeyRow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let chip = move |keys: &[&str]| {
            div()
                .flex_shrink_0()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(theme.gray(1).opacity(0.16))
                .text_size(px(11.))
                .child(chip_text(keys))
        };
        let dot = move || div().text_color(theme.gray(1).opacity(0.45)).child("·");
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.gray(3))
            .bg(theme.gray(12))
            .text_size(px(12.))
            .text_color(theme.gray(1))
            .font_weight(FontWeight::MEDIUM)
            .font_family(crate::theme::UI_FONT)
            .whitespace_nowrap()
            .shadow_lg()
            .child(chip(Key::QuickLook.chips()))
            .child(tr::screenshot_card::tips::keys_preview())
            .child(dot())
            .child(chip(Key::Copy.chips()))
            .child(tr::screenshot_card::tips::keys_copy())
            .child(dot())
            .child(chip(Key::Save.chips()))
            .child(tr::screenshot_card::tips::keys_save())
            .when(cfg!(target_os = "macos"), |row| {
                row.child(dot()).child(tr::screenshot_card::tips::keys_swipe())
            })
    }
}

pub fn open(
    content: impl FnOnce(&mut Window, &mut App) -> AnyView + 'static,
    align_end: bool,
    bounds: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
    show_at: Instant,
    cx: &mut App,
) -> Option<WindowHandle<TipView>> {
    #[cfg(target_os = "linux")]
    let kind = if crate::app_windows::uses_wayland() {
        let WindowKind::LayerShell(mut options) = super::wayland_layer_kind(bounds, work_area)
        else {
            return None;
        };
        options.keyboard_interactivity = gpui::layer_shell::KeyboardInteractivity::None;
        WindowKind::LayerShell(options)
    } else {
        WindowKind::PopUp
    };
    #[cfg(not(target_os = "linux"))]
    let kind = {
        let _ = work_area;
        WindowKind::PopUp
    };
    let handle = cx
        .open_window(
            WindowOptions {
                #[cfg(target_os = "linux")]
                app_id: Some(crate::app_windows::app_id().into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                titlebar: None,
                kind,
                focus: false,
                show: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                let content = content(window, cx);
                cx.new(|_| TipView {
                    content,
                    align_end,
                    shown_at: show_at,
                    hidden: None,
                    empty: false,
                    ticker: None,
                })
            },
        )
        .map_err(|error| tracing::warn!("screenshot card tooltip failed to open: {error:#}"))
        .ok()?;
    let native = handle
        .update(cx, |_, window, _| {
            #[cfg(target_os = "linux")]
            if window.wayland_surface().is_some() {
                crate::linux_input::set_click_through(window, true);
            }
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: super::overlay_level() + 1,
                    join_all_spaces: true,
                    shadow: false,
                },
            );
            platform::show_window_without_focus(window);
            // X11 has no native handle: the pointer passes through its
            // input shape instead.
            #[cfg(target_os = "linux")]
            platform::set_x11_click_through(window, true);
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
    fn the_key_row_sits_beside_the_card_and_stays_on_screen() {
        let card = Bounds {
            origin: point(px(40.), px(700.)),
            size: size(px(210.), px(150.)),
        };
        let (left, end) = key_row_bounds(card, work_area(), Side::Left);
        assert!(!end);
        assert_eq!(left.origin.x, px(40. + 210. + KEY_ROW_GAP));
        assert_eq!(left.origin.y + left.size.height, px(850.));
        assert!(!left.intersects(&card));
        let right_card = Bounds {
            origin: point(px(1440. - 40. - 210.), px(700.)),
            size: size(px(210.), px(150.)),
        };
        let (right, end) = key_row_bounds(right_card, work_area(), Side::Right);
        assert!(end);
        assert_eq!(right.origin.x + right.size.width, right_card.origin.x - px(KEY_ROW_GAP));
        // A card at the very bottom of a short screen: the row stays whole.
        let low = Bounds {
            origin: point(px(40.), px(880.)),
            size: size(px(210.), px(150.)),
        };
        let (low_row, _) = key_row_bounds(low, work_area(), Side::Left);
        assert!(low_row.origin.y + low_row.size.height <= px(900.));
    }

    #[test]
    fn key_chips_read_as_the_platform_writes_them() {
        assert_eq!(chip_text(Key::QuickLook.chips()), "Space");
        if cfg!(target_os = "macos") {
            assert_eq!(chip_text(Key::Copy.chips()), "⌘C");
        } else {
            assert_eq!(chip_text(Key::Save.chips()), "Ctrl+S");
        }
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
