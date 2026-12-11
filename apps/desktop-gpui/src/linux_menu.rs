//! A pop-up menu on Linux, where the pins and the screenshot card have no
//! native one: a small window listing the same rows the macOS and Windows
//! menus show. A row is chosen with a click; Escape or a press anywhere
//! outside the menu closes it with nothing chosen.
//!
//! On X11 the menu opens at the pointer, and both are read from the X
//! server, since a window the window manager leaves alone (override-redirect)
//! does not get the keyboard. On Wayland a client knows neither the pointer
//! nor where its windows are, so the menu is a popup of the window that was
//! clicked, at the click. It takes a grab: the desktop gives it the keyboard
//! and closes it on a press in another app. A press in Cap's own windows
//! still reaches them, so the pin and the card close it themselves
//! ([`close_open`]).

use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Point, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    prelude::FluentBuilder as _, px, size,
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

/// Where a menu opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// At the pointer, in gpui's global points (X11).
    Pointer((f32, f32)),
    /// As a popup of `parent` at `at`, a point in that window (Wayland).
    Popup {
        parent: AnyWindowHandle,
        at: Point<Pixels>,
    },
}

/// Where the menu for a press in `window` opens: at the pointer on X11, at
/// the press in `window` on Wayland. `None` where neither is known.
pub fn place(window: &Window) -> Option<Place> {
    place_for(
        pointer(window.scale_factor()),
        cap_recording::screenshot::uses_wayland_portal(),
        window.window_handle(),
        window.mouse_position(),
    )
}

/// `pointer`: the X server's, where there is one. `parent` and `at`: the
/// window pressed and where in it.
fn place_for(
    pointer: Option<(f32, f32)>,
    wayland: bool,
    parent: AnyWindowHandle,
    at: Point<Pixels>,
) -> Option<Place> {
    match pointer {
        Some(pointer) => Some(Place::Pointer(pointer)),
        None => wayland.then_some(Place::Popup { parent, at }),
    }
}

/// Shows `entries` at `place` and resolves to the index of the row chosen,
/// or `None` when the menu closed without a choice or could not open.
pub async fn choose(entries: Vec<Entry>, place: Place, cx: &mut AsyncApp) -> Option<usize> {
    let (sender, receiver) = flume::bounded(1);
    cx.update(|cx| match place {
        Place::Pointer(at) => open(entries, at, sender, cx),
        Place::Popup { parent, at } => open_popup(entries, parent, at, sender, cx),
    });
    receiver.recv_async().await.ok().flatten()
}

/// The Wayland menu that is up and the window it is a popup of.
#[derive(Clone, Copy)]
struct OpenPopup {
    menu: WindowHandle<PopupMenu>,
    parent: AnyWindowHandle,
}

impl OpenPopup {
    fn is_on(&self, parent: AnyWindowHandle) -> bool {
        self.parent == parent
    }
}

thread_local! {
    /// The Wayland menu that is up. Only one popup may hold the grab.
    static OPEN_POPUP: RefCell<Option<OpenPopup>> = const { RefCell::new(None) };
    /// When a press in Cap last closed a Wayland menu.
    static CLOSED_BY_PRESS: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// A press that closes a menu opens none: a right-click or ⋯ while a menu is
/// up only closes it, as on macOS. Long enough to cover the press and its
/// release.
const PRESS_CLOSES_FOR: Duration = Duration::from_millis(500);

/// Closes the Wayland menu that is up, if any, for a press in one of Cap's
/// own windows: the desktop sends those to Cap rather than closing the menu.
pub fn close_open(cx: &mut App) {
    if close_menu(|_| true, cx) {
        CLOSED_BY_PRESS.with(|closed| closed.set(Some(Instant::now())));
    }
}

/// Closes the Wayland menu that is up on `parent`, before `parent` goes: a
/// desktop drops the app that destroys a window with a popup still open on
/// it.
pub fn close_on(parent: AnyWindowHandle, cx: &mut App) {
    close_menu(|open| open.is_on(parent), cx);
}

/// Closes the menu that is up if `which` picks it. Whether one closed.
fn close_menu(which: impl FnOnce(&OpenPopup) -> bool, cx: &mut App) -> bool {
    let Some(open) = OPEN_POPUP.with(|open| {
        let mut open = open.borrow_mut();
        if open.as_ref().is_some_and(which) {
            open.take()
        } else {
            None
        }
    }) else {
        return false;
    };
    open.menu
        .update(cx, |menu, window, cx| menu.finish(None, window, cx))
        .is_ok()
}

/// Whether a menu request opens a menu: not when it closed the one that was
/// up, nor right after a press closed one. Either way it uses up that press,
/// so the next request is not held back by it.
fn request_opens(was_open: bool, now: Instant) -> bool {
    let closed_by_press = CLOSED_BY_PRESS.with(Cell::take);
    !was_open && !just_closed(closed_by_press, now)
}

/// Whether a press closed a menu `since` ago or less, which a new menu
/// request then only finishes.
fn just_closed(closed_at: Option<Instant>, now: Instant) -> bool {
    closed_at.is_some_and(|at| now.saturating_duration_since(at) < PRESS_CLOSES_FOR)
}

/// The popup grows down and right from the press, and flips or slides to
/// stay on the monitor, as the X11 menu does.
fn popup_options(parent: AnyWindowHandle, at: Point<Pixels>) -> gpui::popup::PopupOptions {
    use gpui::popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity, PopupOptions};
    PopupOptions {
        parent,
        anchor_rect: Bounds {
            origin: at,
            size: size(px(1.), px(1.)),
        },
        anchor: PopupAnchor::TopLeft,
        gravity: PopupGravity::BottomRight,
        constraint_adjustment: PopupConstraintAdjustment::FLIP_X
            | PopupConstraintAdjustment::FLIP_Y
            | PopupConstraintAdjustment::SLIDE_X
            | PopupConstraintAdjustment::SLIDE_Y,
        offset: point(px(0.), px(0.)),
        grab: true,
    }
}

fn open_popup(
    entries: Vec<Entry>,
    parent: AnyWindowHandle,
    at: Point<Pixels>,
    sender: flume::Sender<Option<usize>>,
    cx: &mut App,
) {
    // A press in Cap while a menu is up closes that menu, as a press outside
    // a menu does on macOS, and opens none: a second grabbing popup may not
    // open beside the first.
    let was_open = close_menu(|_| true, cx);
    if !request_opens(was_open, Instant::now()) {
        let _ = sender.try_send(None);
        return;
    }
    let height = parent
        .update(cx, |_, window, cx| {
            window
                .display(cx)
                .map(|display| f32::from(display.bounds().size.height))
        })
        .ok()
        .flatten()
        .or_else(|| {
            cx.primary_display()
                .map(|display| f32::from(display.bounds().size.height))
        })
        .unwrap_or_else(|| menu_size(&entries).1 + 2. * SCREEN_MARGIN);
    let size_points = fitted_size(&entries, height);
    let reply = sender.clone();
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(size_points.0), px(size_points.1)),
            })),
            titlebar: None,
            kind: WindowKind::AnchoredPopup(popup_options(parent, at)),
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| PopupMenu::new(entries, reply, false, window, cx)),
    );
    match opened {
        Ok(handle) => {
            OPEN_POPUP.with(|open| {
                *open.borrow_mut() = Some(OpenPopup {
                    menu: handle,
                    parent,
                })
            });
            tracing::info!(x = f32::from(at.x), y = f32::from(at.y), "context menu opened");
        }
        Err(error) => {
            tracing::warn!("context menu popup failed to open: {error:#}");
            let _ = sender.try_send(None);
        }
    }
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
        move |window, cx| cx.new(|cx| PopupMenu::new(entries, reply, true, window, cx)),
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
    handle: AnyWindowHandle,
    focus: FocusHandle,
}

impl PopupMenu {
    /// `x11`: Escape and outside presses are read from the X server. A
    /// Wayland popup gets the keyboard from its grab, and the desktop closes
    /// it on a press in another app.
    fn new(
        entries: Vec<Entry>,
        reply: flume::Sender<Option<usize>>,
        x11: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        if x11 {
            Self::watch_x11(window, cx);
        } else {
            window.focus(&focus, cx);
        }
        Self {
            entries,
            reply: Some(reply),
            handle: window.window_handle(),
            focus,
        }
    }

    fn watch_x11(window: &mut Window, cx: &mut Context<Self>) {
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
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            self.finish(None, window, cx);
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
        self.forget();
        window.remove_window();
    }

    /// No longer the Wayland menu that is up.
    fn forget(&self) {
        let _ = OPEN_POPUP.try_with(|open| {
            let mut open = open.borrow_mut();
            if open
                .as_ref()
                .is_some_and(|open| AnyWindowHandle::from(open.menu) == self.handle)
            {
                *open = None;
            }
        });
    }
}

impl Drop for PopupMenu {
    fn drop(&mut self) {
        // The desktop closed the popup (a press in another app), or its
        // parent window closed.
        if let Some(reply) = self.reply.take() {
            let _ = reply.try_send(None);
            tracing::info!("context menu closed");
        }
        self.forget();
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
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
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

    fn window(id: u64) -> AnyWindowHandle {
        WindowHandle::<PopupMenu>::new(gpui::WindowId::from(id)).into()
    }

    #[test]
    fn on_wayland_the_menu_opens_at_the_press_in_the_window_pressed() {
        let parent = window(7);
        let at = point(px(120.), px(40.));
        assert_eq!(
            place_for(None, true, parent, at),
            Some(Place::Popup { parent, at })
        );
        // X11 keeps opening it at the pointer.
        assert_eq!(
            place_for(Some((300., 200.)), false, parent, at),
            Some(Place::Pointer((300., 200.)))
        );
        assert_eq!(place_for(None, false, parent, at), None);
    }

    #[test]
    fn the_wayland_menu_takes_the_grab_and_stays_on_the_monitor() {
        use gpui::popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity};
        let parent = window(3);
        let at = point(px(50.), px(60.));
        let options = popup_options(parent, at);
        assert!(options.grab);
        assert_eq!(options.parent, parent);
        assert_eq!(options.anchor_rect.origin, at);
        // Down and right from the press, like the X11 menu, flipped or slid
        // where that would leave the monitor.
        assert_eq!(options.anchor, PopupAnchor::TopLeft);
        assert_eq!(options.gravity, PopupGravity::BottomRight);
        assert!(options.constraint_adjustment.contains(
            PopupConstraintAdjustment::FLIP_X
                | PopupConstraintAdjustment::FLIP_Y
                | PopupConstraintAdjustment::SLIDE_X
                | PopupConstraintAdjustment::SLIDE_Y
        ));
    }

    #[test]
    fn a_press_that_closed_a_menu_opens_none() {
        let now = Instant::now();
        assert!(!just_closed(None, now));
        assert!(just_closed(Some(now), now + Duration::from_millis(200)));
        assert!(!just_closed(Some(now), now + PRESS_CLOSES_FOR));
    }

    #[test]
    fn a_request_that_closes_a_menu_does_not_hold_back_the_next() {
        let now = Instant::now();
        // A right-click on the pin closes its menu (`close_open` marks the
        // press) and opens none...
        CLOSED_BY_PRESS.with(|closed| closed.set(Some(now)));
        assert!(!request_opens(true, now));
        // ...and the next right-click, even right after, opens one.
        assert!(request_opens(false, now + Duration::from_millis(100)));
        // A press that closed a menu still holds back the request it made.
        CLOSED_BY_PRESS.with(|closed| closed.set(Some(now)));
        assert!(!request_opens(false, now + Duration::from_millis(100)));
        assert!(request_opens(false, now + Duration::from_millis(200)));
    }

    #[test]
    fn a_window_closes_only_its_own_menu() {
        let open = OpenPopup {
            menu: WindowHandle::<PopupMenu>::new(gpui::WindowId::from(9)),
            parent: window(3),
        };
        assert!(open.is_on(window(3)));
        assert!(!open.is_on(window(4)));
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
