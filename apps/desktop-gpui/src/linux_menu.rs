//! A pop-up menu on X11, where the pins and the screenshot card have no
//! native one: a small window at the pointer listing the same rows the
//! macOS and Windows menus show. A row is chosen with a click; Escape or a
//! press anywhere outside the menu closes it with nothing chosen. Both are
//! read from the X server, since a window the window manager leaves alone
//! (override-redirect) does not get the keyboard.

use std::time::Duration;

use gpui::{
    App, AppContext as _, AsyncApp, Bounds, Context, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, WindowBounds, WindowKind, WindowOptions,
    div, point, prelude::FluentBuilder as _, px, size,
};

use crate::theme::LocaleFont as _;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Item {
        label: SharedString,
        keys: Option<SharedString>,
        checked: bool,
    },
    /// A greyed group label.
    Header(SharedString),
    Separator,
}

const WIDTH: f32 = 240.;
const ROW: f32 = 26.;
const HEADER: f32 = 24.;
const SEPARATOR: f32 = 9.;
const PAD: f32 = 4.;
const POLL: Duration = Duration::from_millis(16);

fn entry_height(entry: &Entry) -> f32 {
    match entry {
        Entry::Item { .. } => ROW,
        Entry::Header(_) => HEADER,
        Entry::Separator => SEPARATOR,
    }
}

/// The menu's size in points for `entries`.
pub fn menu_size(entries: &[Entry]) -> (f32, f32) {
    (
        WIDTH,
        2. * PAD + 2. + entries.iter().map(entry_height).sum::<f32>(),
    )
}

/// Space kept between a menu that fills the monitor's height and its edges.
const SCREEN_MARGIN: f32 = 8.;

/// The menu's size on a monitor `height` points tall: no taller than fits,
/// its rows scrolling inside.
pub fn fitted_size(entries: &[Entry], height: f32) -> (f32, f32) {
    let (width, full) = menu_size(entries);
    (width, full.min((height - 2. * SCREEN_MARGIN).max(ROW * 4.)))
}

/// Where a menu of `size` opens for the pointer at `at`: its top-left corner
/// at the pointer, moved left or up to stay whole on `area`.
pub fn menu_origin(at: (f32, f32), size: (f32, f32), area: (f32, f32, f32, f32)) -> (f32, f32) {
    let (x, y, width, height) = area;
    let left = if at.0 + size.0 <= x + width {
        at.0
    } else {
        (at.0 - size.0).max(x)
    };
    let top = if at.1 + size.1 <= y + height {
        at.1
    } else {
        (at.1 - size.1).max(y)
    };
    (left, top)
}

/// The pointer in gpui's global points, for a window at `scale`. `None`
/// where X11 cannot say (Wayland).
pub fn pointer(scale: f32) -> Option<(f32, f32)> {
    let (x, y) = crate::x11_query::pointer()?;
    Some((x as f32 / scale, y as f32 / scale))
}

/// Shows `entries` at `at` (gpui's global points) and resolves to the index
/// of the row chosen, or `None` when the menu closed without a choice or
/// could not open.
pub async fn choose(entries: Vec<Entry>, at: (f32, f32), cx: &mut AsyncApp) -> Option<usize> {
    let (sender, receiver) = flume::bounded(1);
    cx.update(|cx| open(entries, at, sender, cx));
    receiver.recv_async().await.ok().flatten()
}

fn open(entries: Vec<Entry>, at: (f32, f32), sender: flume::Sender<Option<usize>>, cx: &mut App) {
    let full = menu_size(&entries);
    let area = crate::app_windows::x11_monitor_at(at, cx)
        .or_else(|| {
            cx.primary_display().map(|display| {
                let bounds = display.bounds();
                (
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                )
            })
        })
        .unwrap_or((at.0, at.1, full.0, full.1));
    let size_points = fitted_size(&entries, area.3);
    let origin = menu_origin(at, size_points, area);
    let bounds = Bounds {
        origin: point(px(origin.0), px(origin.1)),
        size: size(px(size_points.0), px(size_points.1)),
    };
    let reply = sender.clone();
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| PopupMenu::new(entries, reply, window, cx)),
    );
    match opened {
        Ok(_) => tracing::info!(x = origin.0, y = origin.1, "context menu opened"),
        Err(error) => {
            tracing::warn!("context menu window failed to open: {error:#}");
            let _ = sender.try_send(None);
        }
    }
}

struct PopupMenu {
    entries: Vec<Entry>,
    reply: Option<flume::Sender<Option<usize>>>,
}

impl PopupMenu {
    fn new(
        entries: Vec<Entry>,
        reply: flume::Sender<Option<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Escape, or a press outside the menu, closes it. A button still
        // down from the click that opened the menu is not a press.
        cx.spawn_in(window, async move |this, cx| {
            let mut was_down = true;
            let mut escape_was = true;
            loop {
                cx.background_executor().timer(POLL).await;
                let escape = crate::x11_query::escape_held();
                let buttons = crate::x11_query::buttons();
                let closed = this
                    .update_in(cx, |this, window, cx| {
                        if escape && !escape_was {
                            this.finish(None, window, cx);
                            return true;
                        }
                        if let Some((down, (x, y))) = buttons {
                            let scale = f64::from(window.scale_factor());
                            let bounds = window.bounds();
                            let inside = x / scale >= f64::from(f32::from(bounds.origin.x))
                                && y / scale >= f64::from(f32::from(bounds.origin.y))
                                && x / scale
                                    < f64::from(f32::from(bounds.origin.x + bounds.size.width))
                                && y / scale
                                    < f64::from(f32::from(bounds.origin.y + bounds.size.height));
                            if down && !was_down && !inside {
                                this.finish(None, window, cx);
                                return true;
                            }
                        }
                        false
                    })
                    .unwrap_or(true);
                if closed {
                    break;
                }
                escape_was = escape;
                was_down = buttons.is_some_and(|(down, _)| down);
            }
        })
        .detach();
        Self {
            entries,
            reply: Some(reply),
        }
    }

    fn finish(&mut self, choice: Option<usize>, window: &mut Window, _: &mut Context<Self>) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.try_send(choice);
            if let Some(index) = choice {
                tracing::info!(index, "context menu row chosen");
            } else {
                tracing::info!("context menu closed");
            }
        }
        window.remove_window();
    }
}

impl Drop for PopupMenu {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.try_send(None);
        }
    }
}

impl Render for PopupMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = gpui::rgb(0x1f1f22);
        let hover = gpui::rgb(0x3a3a40);
        let line = gpui::rgb(0x3a3a3f);
        let text = gpui::rgb(0xf2f2f4);
        let dim = gpui::rgb(0x9a9aa2);
        let rows =
            self.entries
                .iter()
                .enumerate()
                .map(|(index, entry)| match entry {
                    Entry::Item {
                        label,
                        keys,
                        checked,
                    } => div()
                        .id(("context-menu-row", index))
                        .flex_none()
                        .h(px(ROW))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(4.))
                        .text_color(text)
                        .hover(move |style| style.bg(hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.finish(Some(index), window, cx)
                        }))
                        .child(
                            div()
                                .w(px(14.))
                                .flex_none()
                                .when(*checked, |check| check.child("✓")),
                        )
                        .child(div().flex_1().truncate().child(label.clone()))
                        .when_some(keys.clone(), |row, keys| {
                            row.child(div().flex_none().text_color(dim).child(keys))
                        })
                        .into_any_element(),
                    Entry::Header(label) => div()
                        .flex_none()
                        .h(px(HEADER))
                        .px(px(8.))
                        .flex()
                        .items_end()
                        .pb(px(3.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(dim)
                        .child(label.clone())
                        .into_any_element(),
                    Entry::Separator => div()
                        .flex_none()
                        .h(px(SEPARATOR))
                        .flex()
                        .items_center()
                        .child(div().h(px(1.)).w_full().bg(line))
                        .into_any_element(),
                });
        div()
            .size_full()
            .p(px(PAD))
            .bg(background)
            .border_1()
            .border_color(line)
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .text_size(px(13.))
            .child(
                // Rows past a short monitor's height scroll.
                div()
                    .id("context-menu-rows")
                    .size_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_opens_at_the_pointer_and_stays_on_the_monitor() {
        let area = (1920., 0., 1280., 1024.);
        let size = (240., 300.);
        assert_eq!(menu_origin((2000., 100.), size, area), (2000., 100.));
        // Near the right edge it opens to the left of the pointer; near the
        // bottom, above it.
        assert_eq!(menu_origin((3100., 100.), size, area), (2860., 100.));
        assert_eq!(menu_origin((2000., 900.), size, area), (2000., 600.));
        assert_eq!(menu_origin((3190., 1020.), size, area), (2950., 720.));
    }

    #[test]
    fn a_menu_taller_than_the_monitor_fits_and_scrolls() {
        let item = Entry::Item {
            label: "Row".into(),
            keys: None,
            checked: false,
        };
        let entries = vec![item; 20];
        let full = menu_size(&entries).1;
        assert_eq!(fitted_size(&entries, 1080.).1, full);
        assert_eq!(fitted_size(&entries, 450.).1, 450. - 2. * SCREEN_MARGIN);
        // It opens whole on the monitor.
        let size = fitted_size(&entries, 450.);
        let (_, top) = menu_origin((100., 400.), size, (0., 0., 800., 450.));
        assert!(top >= 0. && top + size.1 <= 450.);
    }

    #[test]
    fn the_menu_is_as_tall_as_its_rows() {
        let item = Entry::Item {
            label: "Close".into(),
            keys: Some("Ctrl+W".into()),
            checked: false,
        };
        let entries = [
            item.clone(),
            Entry::Separator,
            Entry::Header("Opacity".into()),
            item,
        ];
        assert_eq!(
            menu_size(&entries),
            (WIDTH, 2. * PAD + 2. + ROW * 2. + SEPARATOR + HEADER)
        );
    }
}
