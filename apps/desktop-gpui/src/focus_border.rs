//! The Focus ring: a soft outline just outside the window Focus records.
//!
//! The picker draws it around the picked window while Focus is on, and a
//! recording keeps it up in a window of its own: a transparent panel over the
//! recorded window's display that ignores the mouse and stays out of
//! captures, following the window if it moves. It marks which window is
//! being recorded without sitting on any of its pixels.

use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Global, IntoElement, ParentElement as _, Render, Styled as _,
    Task, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, px, size,
};
use scap_targets::{DisplayId, WindowId};

use crate::{
    platform,
    target_overlay::{AreaRect, HoveredWindow},
    theme::Theme,
};

/// Recording keeps the ring up only where its window can let clicks through
/// to the app being recorded: macOS, and X11 (a window shaped to the ring).
/// Windows still needs that, and Wayland cannot place a window, so there the
/// ring shows in the picker alone.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// How far outside the window the ring sits, so it never covers the window.
const OUTSET: f32 = 4.;
const WIDTH: f32 = 2.;
/// How often a recording rereads where its window is.
const FOLLOW: Duration = Duration::from_millis(120);

/// The corner radius of other apps' windows, which the ring follows.
pub(crate) const WINDOW_RADIUS: f32 = if cfg!(target_os = "macos") {
    16.
} else if cfg!(windows) {
    8.
} else {
    10.
};

/// The ring around `window`, positioned in the same space as `window`: a
/// crisp line with two fainter ones outside it for a glow. Borders only, since
/// gpui paints a box shadow under the whole element and would tint the window.
pub fn ring(window: AreaRect, theme: &Theme) -> impl IntoElement {
    let color = gpui::Hsla::from(theme.blue_9);
    let band = |outset: f32, alpha: f32| {
        div()
            .absolute()
            .left(px(window.x - outset))
            .top(px(window.y - outset))
            .w(px(window.width + 2. * outset))
            .h(px(window.height + 2. * outset))
            .rounded(px(WINDOW_RADIUS + outset))
            .border(px(WIDTH))
            .border_color(color.opacity(alpha))
    };
    div()
        .absolute()
        .size_full()
        .child(band(OUTSET + 2. * WIDTH, 0.1))
        .child(band(OUTSET + WIDTH, 0.28))
        .child(band(OUTSET, 0.9))
}

struct FocusBorderWindow(WindowHandle<FocusBorder>);
impl Global for FocusBorderWindow {}

pub struct FocusBorder {
    window: WindowId,
    display: DisplayId,
    bounds: Option<AreaRect>,
    theme: Theme,
    #[cfg(target_os = "linux")]
    x11: Option<x11::Ring>,
    _follow: Task<()>,
}

impl FocusBorder {
    fn new(target: HoveredWindow, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let follow = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FOLLOW).await;
                let Ok(id) = this.read_with(cx, |this, _| this.window.clone()) else {
                    return;
                };
                let lookup = id.clone();
                let found = cx
                    .background_executor()
                    .spawn(async move { locate(&lookup) })
                    .await;
                let updated = this.update(cx, |this, cx| {
                    if found
                        .as_ref()
                        .is_some_and(|found| found.display_id != this.display)
                    {
                        return true;
                    }
                    let bounds = found.map(|found| found.bounds);
                    if this.bounds != bounds {
                        this.bounds = bounds;
                        cx.notify();
                    }
                    false
                });
                match updated {
                    Ok(false) => {}
                    // The window went to another display: the ring's panel
                    // covers one display, so a new one opens over the other.
                    Ok(true) => {
                        cx.update(|cx| cx.defer(move |cx| reopen(&id, cx)));
                        return;
                    }
                    Err(_) => return,
                }
            }
        });
        Self {
            window: target.id,
            display: target.display_id,
            bounds: Some(target.bounds),
            theme: Theme::for_window(window, cx, false),
            #[cfg(target_os = "linux")]
            x11: None,
            _follow: follow,
        }
    }
}

impl Render for FocusBorder {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        if let Some(ring) = self.x11.as_mut() {
            return ring.render(self.bounds, _window, &self.theme);
        }
        div()
            .size_full()
            .relative()
            .children(self.bounds.map(|bounds| ring(bounds, &self.theme)))
            .into_any_element()
    }
}

#[cfg(target_os = "macos")]
fn locate(id: &WindowId) -> Option<HoveredWindow> {
    let (display, bounds, app_name) =
        scap_targets::Window::from_id_direct(id)?.on_screen_placement()?;
    Some(HoveredWindow::new(
        id.clone(),
        app_name,
        display.id(),
        &bounds,
    ))
}

#[cfg(not(target_os = "macos"))]
fn locate(id: &WindowId) -> Option<HoveredWindow> {
    scap_targets::Window::from_id(id)
        .as_ref()
        .and_then(HoveredWindow::from_window)
}

fn reopen(target: &WindowId, cx: &mut App) {
    if cx.has_global::<FocusBorderWindow>() {
        open(target, cx);
    }
}

/// Puts the ring around `target` for the length of a recording. The native
/// id of the ring's own window comes back, for the capture to leave out.
#[cfg_attr(target_os = "linux", allow(unreachable_code))]
pub fn open(target: &WindowId, cx: &mut App) -> Option<WindowId> {
    if !SUPPORTED {
        return None;
    }
    #[cfg(target_os = "linux")]
    if !crate::foreign_window::can_arrange() {
        return None;
    }
    close(cx);
    let found = scap_targets::Window::from_id(target)?;
    let target = HoveredWindow::from_window(&found)?;
    let display = found.display()?;
    #[cfg(target_os = "linux")]
    return x11::open(target, &display, cx);
    let logical = display.raw_handle().logical_bounds()?;
    let (x, y) = (logical.position().x(), logical.position().y());
    let (width, height) = (logical.size().width(), logical.size().height());

    let handle = cx
        .open_window(
            WindowOptions {
                // Moved onto its display right after opening, as the picker's
                // overlays are: gpui's origin math cannot say "cover this display".
                window_bounds: Some(WindowBounds::Windowed(gpui::Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(width as f32), px(height as f32)),
                })),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| FocusBorder::new(target, window, cx)),
        )
        .inspect_err(|error| tracing::warn!("focus ring window failed to open: {error:#}"))
        .ok()?;
    cx.set_global(FocusBorderWindow(handle));

    let (native, number) = handle
        .update(cx, |_, window, _| {
            (
                platform::native_window(window),
                platform::window_number(window),
            )
        })
        .ok()?;
    let native = native?;
    // Out of every capture, and clicks go straight through to the window it
    // marks. Without both the ring would be in the video, or in the way.
    let hidden = platform::set_window_capture_hidden(&native, true);
    let click_through = platform::set_window_click_through(&native, true);
    if !click_through {
        tracing::warn!(
            hidden,
            "focus ring could not let clicks through; not showing it"
        );
        close(cx);
        return None;
    }
    // AppKit re-enters gpui as it orders the panel in, so that runs from a
    // fresh turn with nothing borrowed (see `platform::place_overlay_panel`).
    cx.spawn(async move |cx| {
        let open = cx.update(|cx| {
            cx.try_global::<FocusBorderWindow>()
                .is_some_and(|current| current.0 == handle)
        });
        if open {
            platform::place_overlay_panel(
                &native,
                x,
                y,
                width,
                height,
                platform::recording_area_level() - 1,
            );
        }
    })
    .detach();
    number?.to_string().parse().ok()
}

pub fn close(cx: &mut App) {
    if let Some(FocusBorderWindow(handle)) = cx.try_global::<FocusBorderWindow>() {
        let handle = *handle;
        cx.remove_global::<FocusBorderWindow>();
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

/// The ring on X11: a small override-redirect window that hugs the recorded
/// window, shaped to the ring itself and with no input area, so it never
/// covers a pixel of the window or takes a click. Without a compositor the
/// see-through glow would paint black, so there it is the crisp line alone.
#[cfg(target_os = "linux")]
mod x11 {
    use gpui::{AnyElement, Hsla, IntoElement as _, ParentElement as _, Styled as _};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::{
        ClipOrdering, ConfigureWindowAux, ConnectionExt as _, StackMode,
    };

    use super::*;

    /// x, y, width, height in pixels.
    pub(super) type PixelRect = (i32, i32, i32, i32);

    pub(super) struct Ring {
        id: u32,
        /// The recorded window's display, in root pixels.
        origin: (f64, f64),
        /// A compositor blends the glow; without one only the line shows.
        alpha: bool,
        placed: Option<PixelRect>,
    }

    /// The parts of `outer` outside `inner` (both in the same space): the
    /// bands above and below, and the two sides between them.
    pub(super) fn band_rects(outer: PixelRect, inner: PixelRect) -> Vec<PixelRect> {
        let (ox, oy, ow, oh) = outer;
        let left = inner.0.clamp(ox, ox + ow);
        let top = inner.1.clamp(oy, oy + oh);
        let right = (inner.0 + inner.2).clamp(left, ox + ow);
        let bottom = (inner.1 + inner.3).clamp(top, oy + oh);
        [
            (ox, oy, ow, top - oy),
            (ox, bottom, ow, oy + oh - bottom),
            (ox, top, left - ox, bottom - top),
            (right, top, ox + ow - right, bottom - top),
        ]
        .into_iter()
        .filter(|&(_, _, width, height)| width > 0 && height > 0)
        .collect()
    }

    fn grow((x, y, width, height): PixelRect, by: i32) -> PixelRect {
        (x - by, y - by, width + 2 * by, height + 2 * by)
    }

    /// Where the ring window goes (root pixels) and the shape it keeps
    /// (its own pixels), for a window at `bounds` on a display at `origin`.
    pub(super) fn layout(
        origin: (f64, f64),
        bounds: AreaRect,
        scale: f32,
        alpha: bool,
    ) -> (PixelRect, Vec<PixelRect>) {
        let px = |points: f32| (points * scale).round() as i32;
        let band = px(OUTSET + 2. * WIDTH);
        let window = (
            (origin.0 + f64::from(bounds.x)).round() as i32,
            (origin.1 + f64::from(bounds.y)).round() as i32,
            bounds.width.round() as i32,
            bounds.height.round() as i32,
        );
        let frame = grow(window, band);
        let inside = (band, band, window.2, window.3);
        let shape = if alpha {
            band_rects((0, 0, frame.2, frame.3), inside)
        } else {
            band_rects(grow(inside, px(OUTSET)), grow(inside, px(OUTSET - WIDTH)))
        };
        (frame, shape)
    }

    impl Ring {
        /// Move the ring onto `bounds` and keep it above the window it
        /// marks; with no bounds (the window is gone) it shows nothing.
        pub(super) fn place(&mut self, bounds: Option<AreaRect>, window: &Window) {
            let (frame, shape) = match bounds {
                Some(bounds) => layout(self.origin, bounds, window.scale_factor(), self.alpha),
                None => ((0, 0, 1, 1), Vec::new()),
            };
            if self.placed == Some(frame) && bounds.is_some() {
                return;
            }
            let rects: Vec<_> = shape
                .iter()
                .map(
                    |&(x, y, width, height)| x11rb::protocol::xproto::Rectangle {
                        x: x as i16,
                        y: y as i16,
                        width: width as u16,
                        height: height as u16,
                    },
                )
                .collect();
            let id = self.id;
            let apply = || -> anyhow::Result<()> {
                let (connection, _) = x11rb::connect(None)?;
                connection
                    .shape_rectangles(
                        SO::SET,
                        SK::BOUNDING,
                        ClipOrdering::UNSORTED,
                        id,
                        0,
                        0,
                        &rects,
                    )?
                    .check()?;
                connection
                    .configure_window(
                        id,
                        &ConfigureWindowAux::new()
                            .x(frame.0)
                            .y(frame.1)
                            .width(frame.2.max(1) as u32)
                            .height(frame.3.max(1) as u32)
                            .stack_mode(StackMode::ABOVE),
                    )?
                    .check()?;
                connection.flush()?;
                Ok(())
            };
            match apply() {
                Ok(()) => self.placed = bounds.map(|_| frame),
                Err(error) => tracing::debug!(%error, "focus ring not placed"),
            }
        }

        pub(super) fn render(
            &mut self,
            bounds: Option<AreaRect>,
            window: &Window,
            theme: &Theme,
        ) -> AnyElement {
            self.place(bounds, window);
            let Some(bounds) = bounds else {
                return div().into_any_element();
            };
            let scale = window.scale_factor();
            // The ring window's band, and the window's size, in points.
            let band = ((OUTSET + 2. * WIDTH) * scale).round() / scale;
            let inside = AreaRect {
                x: band,
                y: band,
                width: bounds.width / scale,
                height: bounds.height / scale,
            };
            if self.alpha {
                return div()
                    .size_full()
                    .relative()
                    .child(ring(inside, theme))
                    .into_any_element();
            }
            let color = Hsla::from(theme.blue_9);
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .absolute()
                        .left(px(inside.x - OUTSET))
                        .top(px(inside.y - OUTSET))
                        .w(px(inside.width + 2. * OUTSET))
                        .h(px(inside.height + 2. * OUTSET))
                        .border(px(WIDTH))
                        .border_color(color),
                )
                .into_any_element()
        }
    }

    pub(super) fn open(
        target: HoveredWindow,
        display: &scap_targets::Display,
        cx: &mut App,
    ) -> Option<WindowId> {
        let origin = display.raw_handle().physical_bounds()?.position();
        let handle = cx
            .open_window(
                WindowOptions {
                    app_id: Some(crate::app_windows::app_id().into()),
                    // Placed and shaped right after it opens, before it shows.
                    window_bounds: Some(WindowBounds::Windowed(gpui::Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1.), px(1.)),
                    })),
                    titlebar: None,
                    kind: WindowKind::PopUp,
                    focus: false,
                    show: false,
                    is_resizable: false,
                    is_minimizable: false,
                    window_background: gpui::WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                move |window, cx| cx.new(|cx| FocusBorder::new(target, window, cx)),
            )
            .inspect_err(|error| tracing::warn!("focus ring window failed to open: {error:#}"))
            .ok()?;
        cx.set_global(FocusBorderWindow(handle));
        let shown = handle
            .update(cx, |view, window, _| {
                let id = platform::x11_window_id(window)?;
                if !platform::set_x11_click_through(window, true) {
                    return None;
                }
                let mut ring = Ring {
                    id,
                    origin: (origin.x(), origin.y()),
                    alpha: crate::x11_query::compositing(),
                    placed: None,
                };
                ring.place(view.bounds, window);
                view.x11 = Some(ring);
                platform::set_x11_window_visible(window, true)
                    .inspect_err(|error| tracing::warn!(%error, "focus ring not shown"))
                    .ok()?;
                Some(id)
            })
            .ok()
            .flatten();
        let Some(id) = shown else {
            tracing::warn!("focus ring could not let clicks through; not showing it");
            close(cx);
            return None;
        };
        id.to_string().parse().ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_ring_window_hugs_the_window_it_marks() {
            let bounds = AreaRect {
                x: 100.,
                y: 50.,
                width: 400.,
                height: 300.,
            };
            let (frame, shape) = layout((1920., 0.), bounds, 1., true);
            assert_eq!(frame, (2012, 42, 416, 316));
            // The glow's band, and nothing over the window itself.
            assert_eq!(
                shape,
                vec![
                    (0, 0, 416, 8),
                    (0, 308, 416, 8),
                    (0, 8, 8, 300),
                    (408, 8, 8, 300)
                ]
            );
        }

        #[test]
        fn without_a_compositor_the_ring_is_only_its_line() {
            let bounds = AreaRect {
                x: 0.,
                y: 0.,
                width: 100.,
                height: 100.,
            };
            let (frame, shape) = layout((0., 0.), bounds, 2., false);
            assert_eq!(frame, (-16, -16, 132, 132));
            // OUTSET 4 and WIDTH 2 points at scale 2: 4 px, 8 px out.
            assert_eq!(
                shape,
                vec![
                    (8, 8, 116, 4),
                    (8, 120, 116, 4),
                    (8, 12, 4, 108),
                    (120, 12, 4, 108)
                ]
            );
        }

        #[test]
        fn band_rects_leave_the_inside_out() {
            assert_eq!(
                band_rects((0, 0, 10, 10), (2, 2, 6, 6)),
                vec![(0, 0, 10, 2), (0, 8, 10, 2), (0, 2, 2, 6), (8, 2, 2, 6)]
            );
            assert!(band_rects((0, 0, 10, 10), (0, 0, 10, 10)).is_empty());
        }
    }
}
