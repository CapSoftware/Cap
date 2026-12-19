//! Drawing on screen on Linux. One transparent window over the recorded
//! display (or just the recorded area) paints the strokes and, while drawing
//! is on, takes the pointer. When drawing stops it lets every click through
//! again and stays up only while strokes are still on screen.
//!
//! Linux cannot keep a window out of a capture, so the strokes are in the
//! video the same way they are on macOS, and so would be anything else of
//! Cap's on the recorded frame. Drawing is offered only while the bar is on
//! screen away from the recording (see `app_windows::visible_controls`). On
//! X11 it also needs a compositing manager: without one a see-through window
//! shows black, and the recording would too.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px,
    size,
};

use super::{DrawInput, Frame, Unavailable, global};

/// How often Escape is read from the X server while drawing: often enough
/// that a quick tap (held about 40 ms) is still down at one read. Like
/// macOS's Escape, it counts whichever window has the keyboard.
const ESCAPE_POLL: Duration = Duration::from_millis(20);

/// Whether this desktop can show the strokes over the recording right now.
pub(super) fn desktop_ready(cx: &App) -> Result<(), Unavailable> {
    let wayland = crate::app_windows::uses_wayland();
    let bar = crate::app_windows::visible_controls(cx).map(|controls| controls.desktop);
    ready(wayland, bar, crate::x11_query::compositing)
}

/// `bar`: where the bar is kept on screen away from the recording, if it is.
fn ready(
    wayland: bool,
    bar: Option<crate::linux_controls_place::Desktop>,
    compositing: impl FnOnce() -> bool,
) -> Result<(), Unavailable> {
    // KDE, wlroots and GNOME get their own surfaces later.
    let x11_bar = !wayland && bar == Some(crate::linux_controls_place::Desktop::X11);
    if x11_bar && compositing() {
        Ok(())
    } else {
        Err(Unavailable::Desktop)
    }
}

/// The frame the strokes cover: the recorded area itself for an Area
/// recording, so the bar beside the area stays clickable; else the display.
pub(super) fn frame(display: Frame, area: Option<Frame>) -> Frame {
    match area {
        Some(area) => Frame {
            x: display.x + area.x,
            y: display.y + area.y,
            width: area.width,
            height: area.height,
        },
        None => display,
    }
}

/// X11 capture bounds are physical pixels (see
/// `target_overlay::capture_scale_factor`); gpui places windows in points.
fn to_points(frame: Frame, scale: f32) -> Frame {
    let scale = if scale.is_finite() && scale > 0. {
        f64::from(scale)
    } else {
        1.
    };
    Frame {
        x: frame.x / scale,
        y: frame.y / scale,
        width: frame.width / scale,
        height: frame.height / scale,
    }
}

/// Drawing on: opens the surface if the strokes are not already up, takes
/// the pointer and starts reading Escape. False when the surface could not
/// open or take the pointer, and nothing changed.
pub(super) fn start(frame: Frame, cx: &mut App) -> bool {
    let main = cx.global::<crate::app_windows::AppWindows>().main;
    let scale = main
        .update(cx, |_, window, _| {
            crate::target_overlay::capture_scale_factor(window)
        })
        .unwrap_or(1.);
    let frame = to_points(frame, scale);
    if global(cx).surface.is_some_and(|(_, open)| open != frame) {
        super::close_canvas(cx);
    }
    let surface = match global(cx).surface {
        Some((surface, _)) => surface,
        None => {
            let Some(surface) = open_surface(frame, cx) else {
                return false;
            };
            global(cx).surface = Some((surface, frame));
            surface
        }
    };
    if !set_input(surface, true, cx) {
        tracing::warn!("drawing surface could not take the pointer");
        super::close_canvas(cx);
        return false;
    }
    watch_escape(cx);
    true
}

/// Drawing off: every click goes through the surface again. If the surface
/// cannot let clicks through, it closes, strokes and all, so it never keeps
/// the pointer once drawing is off.
pub(super) fn stop(cx: &mut App) {
    ESCAPE_WATCH.fetch_add(1, Ordering::SeqCst);
    if let Some((surface, _)) = global(cx).surface
        && !set_input(surface, false, cx)
    {
        tracing::warn!("drawing surface could not let clicks through; closing it");
        super::close_canvas(cx);
    }
}

fn set_input(surface: WindowHandle<DrawInput>, take: bool, cx: &mut App) -> bool {
    surface
        .update(cx, |_, window, _| {
            crate::linux_input::set_click_through(window, !take)
        })
        .unwrap_or(false)
}

/// Bumped whenever drawing starts or stops, so only the current watch runs.
static ESCAPE_WATCH: AtomicU64 = AtomicU64::new(0);

/// Polls Escape on its own thread for as long as this drawing stays on, so a
/// busy main thread cannot miss a press; only a press reaches the main thread.
fn watch_escape(cx: &mut App) {
    let watch = ESCAPE_WATCH.fetch_add(1, Ordering::SeqCst) + 1;
    let (pressed, on_press) = flume::bounded::<()>(1);
    let spawned = std::thread::Builder::new()
        .name("cap-draw-escape".into())
        .spawn(move || {
            while ESCAPE_WATCH.load(Ordering::SeqCst) == watch {
                if crate::x11_query::escape_held() {
                    pressed.send(()).ok();
                    return;
                }
                std::thread::sleep(ESCAPE_POLL);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "drawing: Escape is not watched");
        return;
    }
    cx.spawn(async move |cx| {
        if on_press.recv_async().await.is_ok() {
            cx.update(|cx| {
                super::escape(cx);
            });
        }
    })
    .detach();
}

/// The surface: an override-redirect popup exactly over `frame`, see-through,
/// that never takes the keyboard and starts out letting every click through.
fn open_surface(frame: Frame, cx: &mut App) -> Option<WindowHandle<DrawInput>> {
    let draw = global(cx);
    let (ink, mode) = (draw.ink.clone(), draw.mode.clone());
    let bounds = Bounds {
        origin: point(px(frame.x as f32), px(frame.y as f32)),
        size: size(px(frame.width as f32), px(frame.height as f32)),
    };
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some(crate::app_windows::app_id().into()),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|cx| {
                    cx.observe(&ink, |_, _, cx| cx.notify()).detach();
                    cx.observe(&mode, |_, _, cx| cx.notify()).detach();
                    DrawInput { ink, mode }
                })
            },
        )
        .inspect_err(|error| tracing::warn!("drawing surface failed to open: {error:#}"))
        .ok()?;
    if !set_input(handle, false, cx) {
        tracing::warn!("drawing surface could not let clicks through");
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
        return None;
    }
    Some(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_controls_place::Desktop;

    #[test]
    fn drawing_needs_x11_the_bar_away_from_the_recording_and_a_compositor() {
        assert_eq!(ready(false, Some(Desktop::X11), || true), Ok(()));
        // No compositing manager: the see-through window would show black.
        assert_eq!(
            ready(false, Some(Desktop::X11), || false),
            Err(Unavailable::Desktop)
        );
        // The bar is hidden for the recording (or on the recorded display).
        assert_eq!(ready(false, None, || true), Err(Unavailable::Desktop));
        // Wayland desktops are not offered yet.
        for bar in [Some(Desktop::LayerShell), Some(Desktop::Placed), None] {
            assert_eq!(ready(true, bar, || true), Err(Unavailable::Desktop));
        }
    }

    #[test]
    fn capture_pixels_become_points_on_a_scaled_desktop() {
        let second = Frame {
            x: 3840.,
            y: 0.,
            width: 3840.,
            height: 2160.,
        };
        assert_eq!(
            to_points(second, 2.),
            Frame {
                x: 1920.,
                y: 0.,
                width: 1920.,
                height: 1080.,
            }
        );
        assert_eq!(to_points(second, 1.), second);
        // A scale the window could not report leaves the frame as it is.
        assert_eq!(to_points(second, 0.), second);
        assert_eq!(to_points(second, f32::NAN), second);
    }

    #[test]
    fn an_area_recording_covers_only_the_area_on_its_display() {
        let display = Frame {
            x: 1920.,
            y: 0.,
            width: 1920.,
            height: 1080.,
        };
        assert_eq!(frame(display, None), display);
        let area = Frame {
            x: 200.,
            y: 100.,
            width: 800.,
            height: 500.,
        };
        assert_eq!(
            frame(display, Some(area)),
            Frame {
                x: 2120.,
                y: 100.,
                width: 800.,
                height: 500.,
            }
        );
    }
}
