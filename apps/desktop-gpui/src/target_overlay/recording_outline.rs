//! Linux: the outline an Area recording keeps on screen, drawn just outside
//! the area. macOS keeps the picker overlay up as the outline and leaves it
//! out of the capture by window number. Linux cannot leave a window out of a
//! capture, so this ring sits beyond the area's edge, where the cropped
//! recording never reaches, and lets every click through.
//!
//! X11: an override-redirect window around the area, shaped to the ring.
//! KDE and wlroots: a layer-shell overlay around the area. GNOME has no layer
//! shell: a full-screen transparent window on the area's display, which the
//! desktop stacks like any other window, so a window the person clicks can
//! cover it.

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, WindowBounds, WindowKind,
    WindowOptions, div, point, px, size,
};

use crate::session::{Phase, RecordingSession};

/// Clear space between the area's edge and the ring, in points: two device
/// pixels or more at any scale, so rounding to pixels never puts a ring
/// pixel inside the recorded area.
const GAP: f32 = 2.;
/// The macOS outline's two strokes: a light band, a thin dark edge outside it.
const LIGHT: f32 = 2.;
const DARK: f32 = 1.;
/// How far the outline reaches past the area's edge.
const REACH: f32 = GAP + LIGHT + DARK;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn right(self) -> f32 {
        self.x + self.width
    }

    fn bottom(self) -> f32 {
        self.y + self.height
    }

    fn grow(self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            width: self.width + 2. * by,
            height: self.height + 2. * by,
        }
    }

    fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// The part of `self` inside `0..width, 0..height`, if any.
    fn clip(self, bounds: (f32, f32)) -> Option<Self> {
        let x = self.x.max(0.);
        let y = self.y.max(0.);
        let right = self.right().min(bounds.0);
        let bottom = self.bottom().min(bounds.1);
        (right > x && bottom > y).then_some(Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }
}

/// Where the outline's window goes and where it draws, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    /// The window, relative to the display's top-left corner.
    pub window: Rect,
    /// The recorded area, relative to the window.
    pub area: Rect,
    /// One point of the ring on screen, relative to the window: where the
    /// window keeps its one pixel of input (an empty input region is not
    /// read as "no input" everywhere).
    pub input: (f32, f32),
}

impl Frame {
    /// What the window must not cover: the area and the gap around it.
    pub fn hole(&self) -> Rect {
        self.area.grow(GAP)
    }
}

/// The outline for `area` on a display of `display` points. `fullscreen`: the
/// window covers the whole display (a desktop that cannot place it), else it
/// covers the ring alone. `None` when no part of the ring is on the display.
pub(crate) fn frame(area: Rect, display: (f32, f32), fullscreen: bool) -> Option<Frame> {
    if !(area.width > 0. && area.height > 0.) {
        return None;
    }
    let outer = area.grow(REACH).clip(display)?;
    let hole = area.grow(GAP);
    // Some band of the ring must be on the display.
    let input = [
        (outer.x, outer.y, outer.width, hole.y - outer.y),
        (outer.x, hole.bottom(), outer.width, outer.bottom() - hole.bottom()),
        (outer.x, outer.y, hole.x - outer.x, outer.height),
        (hole.right(), outer.y, outer.right() - hole.right(), outer.height),
    ]
    .into_iter()
    .find(|(_, _, width, height)| *width >= 1. && *height >= 1.)
    .map(|(x, y, _, _)| (x, y))?;
    let window = if fullscreen {
        Rect {
            x: 0.,
            y: 0.,
            width: display.0,
            height: display.1,
        }
    } else {
        outer
    };
    Some(Frame {
        window,
        area: area.offset(-window.x, -window.y),
        input: (input.0 - window.x, input.1 - window.y),
    })
}

struct Outline {
    handle: AnyWindowHandle,
    _session: Subscription,
}

#[derive(Default)]
struct Outlines(Option<Outline>);

impl Global for Outlines {}

/// True for the outline's window: the clean-capture hide leaves it up.
pub fn is_outline(handle: AnyWindowHandle, cx: &App) -> bool {
    cx.try_global::<Outlines>()
        .and_then(|outlines| outlines.0.as_ref())
        .is_some_and(|outline| outline.handle == handle)
}

pub fn close(cx: &mut App) {
    let Some(outline) = cx.default_global::<Outlines>().0.take() else {
        return;
    };
    outline
        .handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
    tracing::info!("recording area outline closed");
}

/// Puts the outline up for an Area recording that has started, until the
/// session is idle again.
pub fn open(target: &ScreenCaptureTarget, session: &Entity<RecordingSession>, cx: &mut App) {
    close(cx);
    let ScreenCaptureTarget::Area { screen, bounds } = target else {
        return;
    };
    let Some(display) = scap_targets::Display::from_id(screen) else {
        tracing::info!("recording area outline: the display is gone");
        return;
    };
    let Some(display_bounds) = display.raw_handle().logical_bounds() else {
        tracing::info!("recording area outline: the display has no bounds");
        return;
    };
    let main = cx.global::<crate::app_windows::AppWindows>().main;
    let Ok(scale) = main.update(cx, |_, window, _| {
        super::capture_scale_factor(window)
    }) else {
        return;
    };
    // Capture units to points: X11's are device pixels, Wayland's points.
    let area = Rect {
        x: bounds.position().x() as f32 / scale,
        y: bounds.position().y() as f32 / scale,
        width: bounds.size().width() as f32 / scale,
        height: bounds.size().height() as f32 / scale,
    };
    let display_size = (
        display_bounds.size().width() as f32 / scale,
        display_bounds.size().height() as f32 / scale,
    );
    let display_origin = (
        display_bounds.position().x() as f32 / scale,
        display_bounds.position().y() as f32 / scale,
    );
    let wayland = crate::app_windows::uses_wayland();
    let output = if wayland {
        let uuid = display.raw_handle().wayland_uuid();
        let found = cx
            .displays()
            .into_iter()
            .find(|output| uuid.is_some_and(|uuid| output.uuid().is_ok_and(|id| id == uuid)));
        if found.is_none() {
            tracing::info!(?uuid, "recording area outline: no Wayland output for the display");
            return;
        }
        found
    } else {
        None
    };

    let opened = if wayland {
        open_layer(area, display_size, output.as_ref().map(|o| o.id()), cx)
            .or_else(|| open_fullscreen(area, display_size, output.as_ref().map(|o| o.id()), cx))
    } else {
        open_x11(area, display_size, display_origin, cx)
    };
    let Some(handle) = opened else {
        return;
    };
    let subscription = cx.observe(session, |session, cx| {
        if session.read(cx).phase == Phase::Idle {
            cx.defer(close);
        }
    });
    cx.default_global::<Outlines>().0 = Some(Outline {
        handle,
        _session: subscription,
    });
    // The start may have failed before the observer was in place.
    if session.read(cx).phase == Phase::Idle {
        close(cx);
    }
}

fn window_options(bounds: WindowBounds, kind: WindowKind) -> WindowOptions {
    WindowOptions {
        app_id: Some(crate::app_windows::app_id().into()),
        window_bounds: Some(bounds),
        titlebar: None,
        kind,
        focus: false,
        show: true,
        show_quietly: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

fn points(rect: Rect) -> Bounds<gpui::Pixels> {
    Bounds {
        origin: point(px(rect.x), px(rect.y)),
        size: size(px(rect.width), px(rect.height)),
    }
}

/// X11: an override-redirect window over the ring alone, shaped so nothing
/// of it lies over the area or the gap, and with no input.
fn open_x11(
    area: Rect,
    display: (f32, f32),
    origin: (f32, f32),
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    let frame = frame(area, display, false)?;
    let global = frame.window.offset(origin.0, origin.1);
    let handle = cx
        .open_window(
            window_options(WindowBounds::Windowed(points(global)), WindowKind::PopUp),
            |_, cx| cx.new(|_| OutlineView { area: frame.area }),
        )
        .inspect_err(|error| tracing::warn!("recording area outline did not open: {error:#}"))
        .ok()?;
    let hole = frame.hole();
    let passive = handle
        .update(cx, |_, window, _| {
            crate::platform::set_x11_shape_hole(
                window,
                (
                    f64::from(hole.x),
                    f64::from(hole.y),
                    f64::from(hole.width),
                    f64::from(hole.height),
                ),
            ) && crate::platform::set_x11_click_through(window, true)
        })
        .unwrap_or(false);
    // Unshaped, the window would cover the area in the recording.
    if !passive {
        tracing::warn!("recording area outline could not be shaped; removing it");
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
        return None;
    }
    tracing::info!(?frame, "recording area outline shown (X11)");
    Some(handle.into())
}

/// KDE and wlroots: a layer-shell overlay over the ring alone.
fn open_layer(
    area: Rect,
    display: (f32, f32),
    output: Option<gpui::DisplayId>,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    let frame = frame(area, display, false)?;
    let kind = WindowKind::LayerShell(LayerShellOptions {
        namespace: "cap-recording-area".into(),
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: Some((px(frame.window.y), px(0.), px(0.), px(frame.window.x))),
        keyboard_interactivity: KeyboardInteractivity::None,
        ..Default::default()
    });
    let mut options = window_options(WindowBounds::Windowed(points(frame.window)), kind);
    options.display_id = output;
    let handle = match cx.open_window(options, |_, cx| cx.new(|_| OutlineView { area: frame.area })) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::info!("recording area outline: no layer shell here ({error:#})");
            return None;
        }
    };
    let passive = handle
        .update(cx, |_, window, _| pass_clicks(window, frame))
        .unwrap_or(false);
    if !passive {
        handle.update(cx, |_, window, _| window.remove_window()).ok();
        return None;
    }
    tracing::info!(?frame, "recording area outline shown (layer shell)");
    Some(handle.into())
}

/// GNOME: no layer shell, and a window cannot place itself. A transparent
/// full-screen window on the area's display that draws only the ring.
fn open_fullscreen(
    area: Rect,
    display: (f32, f32),
    output: Option<gpui::DisplayId>,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    let frame = frame(area, display, true)?;
    let mut options = window_options(WindowBounds::Fullscreen(points(frame.window)), WindowKind::PopUp);
    options.display_id = output;
    let handle = cx
        .open_window(options, |_, cx| cx.new(|_| OutlineView { area: frame.area }))
        .inspect_err(|error| tracing::warn!("recording area outline did not open: {error:#}"))
        .ok()?;
    let passive = handle
        .update(cx, |_, window, _| pass_clicks(window, frame))
        .unwrap_or(false);
    if !passive {
        handle.update(cx, |_, window, _| window.remove_window()).ok();
        return None;
    }
    tracing::info!(?frame, "recording area outline shown (full screen)");
    Some(handle.into())
}

/// Wayland: one pixel of input, on the ring.
fn pass_clicks(window: &mut Window, frame: Frame) -> bool {
    if window.wayland_surface().is_none() {
        return false;
    }
    let pixel = [Bounds {
        origin: point(px(frame.input.0), px(frame.input.1)),
        size: size(px(1.), px(1.)),
    }];
    window.set_input_region(Some(&pixel[..]));
    true
}

struct OutlineView {
    /// The recorded area, in the window's points.
    area: Rect,
}

impl Render for OutlineView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let light = self.area.grow(GAP + LIGHT);
        let dark = self.area.grow(REACH);
        let band = |rect: Rect| {
            div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
        };
        div()
            .size_full()
            .relative()
            .child(band(light).border_2().border_color(gpui::hsla(0., 0., 1., 0.7)))
            .child(band(dark).border_1().border_color(gpui::hsla(0., 0., 0., 0.45)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: (f32, f32) = (1920., 1080.);

    fn area(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Device pixels a rectangle in points can touch at `scale`.
    fn pixels(rect: Rect, scale: f32) -> (i32, i32, i32, i32) {
        (
            (rect.x * scale).floor() as i32,
            (rect.y * scale).floor() as i32,
            (rect.right() * scale).ceil() as i32,
            (rect.bottom() * scale).ceil() as i32,
        )
    }

    #[test]
    fn an_area_recording_gets_a_ring_outside_the_area() {
        let frame = frame(area(200., 100., 800., 500.), DISPLAY, false).unwrap();
        assert_eq!(frame.window, area(195., 95., 810., 510.));
        assert_eq!(frame.area, area(5., 5., 800., 500.));
        assert_eq!(frame.hole(), area(3., 3., 804., 504.));
    }

    #[test]
    fn no_ring_pixel_lands_inside_the_area_at_any_scale() {
        // The ring starts GAP points out: rounding the hole to device pixels
        // (as the X11 shape and the crop do) still leaves the area clear.
        for scale in [1., 1.25, 1.5, 1.75, 2., 2.5, 3.] {
            for (x, y) in [(200., 100.), (200.4, 100.6), (13.3, 7.7)] {
                let area = area(x, y, 640.2, 360.7);
                let frame = frame(area, DISPLAY, false).unwrap();
                let hole = frame.hole().offset(frame.window.x, frame.window.y);
                let ring_inner = (
                    (hole.x * scale).round() as i32,
                    (hole.y * scale).round() as i32,
                    (hole.right() * scale).round() as i32,
                    (hole.bottom() * scale).round() as i32,
                );
                let recorded = pixels(area, scale);
                assert!(ring_inner.0 < recorded.0 && ring_inner.1 < recorded.1, "{scale} {x}");
                assert!(ring_inner.2 > recorded.2 && ring_inner.3 > recorded.3, "{scale} {x}");
            }
        }
    }

    #[test]
    fn the_ring_is_clipped_to_the_display() {
        let frame = frame(area(0., 0., 400., 300.), DISPLAY, false).unwrap();
        assert_eq!(frame.window, area(0., 0., 405., 305.));
        assert_eq!(frame.area, area(0., 0., 400., 300.));
        // The input pixel sits on the ring that is on screen, never in the area.
        assert_eq!(frame.input, (0., 302.));
    }

    #[test]
    fn a_full_display_area_gets_no_outline() {
        assert_eq!(frame(area(0., 0., 1920., 1080.), DISPLAY, false), None);
        assert_eq!(frame(area(0., 0., 1920., 1080.), DISPLAY, true), None);
        assert_eq!(frame(area(10., 10., 0., 50.), DISPLAY, false), None);
    }

    #[test]
    fn a_full_screen_outline_draws_the_ring_at_the_area() {
        let frame = frame(area(200., 100., 800., 500.), DISPLAY, true).unwrap();
        assert_eq!(frame.window, area(0., 0., 1920., 1080.));
        assert_eq!(frame.area, area(200., 100., 800., 500.));
        assert_eq!(frame.input, (195., 95.));
    }
}
