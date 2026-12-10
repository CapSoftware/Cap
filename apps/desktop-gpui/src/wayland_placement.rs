//! Where Cap's own floating windows open on Wayland: a new pin, the
//! screenshot cards, the text capture notice and Capture History.
//!
//! macOS opens them on the display under the pointer. A Wayland client cannot
//! read the pointer's position, so here that display is the one the last
//! capture was taken on (the display the person just picked an area or a
//! screen on), else the one showing Cap's active window. Where the desktop has layer shell (KDE, wlroots) the windows
//! are layer surfaces on that display's output, at their macOS place. GNOME
//! has no layer shell and places every window itself, so there they are only
//! sized to fit.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{App, Bounds, Pixels, WindowKind, point, px, size};
use scap_targets::{Display, DisplayId};

static LAST_CAPTURE: Mutex<Option<DisplayId>> = Mutex::new(None);

/// The display of each recent screenshot bundle, so a capture's own pin or
/// card opens where it was taken even after a later capture elsewhere.
static BUNDLES: Mutex<Vec<(PathBuf, DisplayId)>> = Mutex::new(Vec::new());
const BUNDLES_KEPT: usize = 32;

pub fn remember_capture(target: &ScreenCaptureTarget) {
    if !crate::app_windows::uses_wayland() {
        return;
    }
    let Some(id) = captured_display(target) else {
        return;
    };
    if let Ok(mut last) = LAST_CAPTURE.lock() {
        *last = Some(id);
    }
}

/// The display a capture of `target` shows; none for a window, which the
/// desktop's picker chooses on Wayland.
fn captured_display(target: &ScreenCaptureTarget) -> Option<DisplayId> {
    match target {
        ScreenCaptureTarget::Display { id } => Some(id.clone()),
        ScreenCaptureTarget::Area { screen, .. } => Some(screen.clone()),
        _ => None,
    }
}

pub fn remember_bundle(bundle: &Path, target: &ScreenCaptureTarget) {
    if !crate::app_windows::uses_wayland() {
        return;
    }
    let Some(id) = captured_display(target) else {
        return;
    };
    if let Ok(mut bundles) = BUNDLES.lock() {
        keep_bundle(&mut bundles, bundle.to_path_buf(), id);
    }
}

fn keep_bundle(bundles: &mut Vec<(PathBuf, DisplayId)>, bundle: PathBuf, id: DisplayId) {
    bundles.retain(|(kept, _)| *kept != bundle);
    bundles.push((bundle, id));
    let excess = bundles.len().saturating_sub(BUNDLES_KEPT);
    bundles.drain(..excess);
}

fn bundle_display_id(bundles: &[(PathBuf, DisplayId)], path: &Path) -> Option<DisplayId> {
    bundles
        .iter()
        .rev()
        .find(|(bundle, _)| path.starts_with(bundle))
        .map(|(_, id)| id.clone())
}

/// On Wayland, the display the screenshot at `path` was captured on, while
/// it is still connected.
pub fn bundle_display(path: &Path) -> Option<Display> {
    if !crate::app_windows::uses_wayland() {
        return None;
    }
    let id = bundle_display_id(&BUNDLES.lock().ok()?, path)?;
    Display::from_id(&id)
}

/// On Wayland, the display of the last capture while it is still connected.
pub fn capture_display() -> Option<Display> {
    if !crate::app_windows::uses_wayland() {
        return None;
    }
    let id = LAST_CAPTURE.lock().ok()?.clone()?;
    Display::from_id(&id)
}

/// On Wayland, where a new window opens in place of the display under the
/// pointer: the display of the last capture, else the display showing Cap's
/// active window, else one showing any of Cap's windows.
pub fn display(cx: &mut App) -> Option<Display> {
    if !crate::app_windows::uses_wayland() {
        return None;
    }
    if let Some(display) = capture_display() {
        return Some(display);
    }
    let found = window_display(cx);
    let id = found.as_ref().map(|display| display.id().to_string());
    tracing::info!(
        ?id,
        "no capture yet: a new window opens on the display of Cap's windows"
    );
    found
}

/// The display showing Cap's active window, else any of its windows, from
/// the output gpui saw each surface enter.
fn window_display(cx: &mut App) -> Option<Display> {
    let windows: Vec<_> = cx.active_window().into_iter().chain(cx.windows()).collect();
    let displays = Display::list();
    windows.into_iter().find_map(|window| {
        let output = window
            .update(cx, |_, window, cx| window.display(cx))
            .ok()
            .flatten()?
            .id();
        displays
            .iter()
            .find(|display| output_matches(display, output, cx))
            .cloned()
    })
}

fn output_matches(display: &Display, output: gpui::DisplayId, cx: &App) -> bool {
    crate::app_windows::wayland_output_id(display, cx) == Some(output)
}

/// The output a window asks for to open on `display` (Wayland only).
pub fn output(display: &Display, cx: &App) -> Option<gpui::DisplayId> {
    crate::app_windows::wayland_output_id(display, cx)
}

/// A layer surface's (top, right, bottom, left) margins for `bounds` on a
/// display at `display`, both in global points, anchored to the top-left.
pub fn top_left_margin(
    bounds: Bounds<Pixels>,
    display: Bounds<Pixels>,
) -> (Pixels, Pixels, Pixels, Pixels) {
    (
        bounds.origin.y - display.origin.y,
        px(0.),
        px(0.),
        bounds.origin.x - display.origin.x,
    )
}

/// An overlay layer surface at `bounds` on the display at `display` (global
/// points), above other windows.
pub fn overlay_kind(
    namespace: &str,
    bounds: Bounds<Pixels>,
    display: Bounds<Pixels>,
    takes_keyboard: bool,
) -> WindowKind {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    WindowKind::LayerShell(LayerShellOptions {
        namespace: namespace.to_string(),
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: Some(top_left_margin(bounds, display)),
        keyboard_interactivity: if takes_keyboard {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        },
        ..Default::default()
    })
}

/// GNOME, where the desktop picks the display: `frame` made no wider or taller
/// than every display less `inset` on each side, centred where it was, so it
/// fits whichever display it opens on.
pub fn fit_every_display(
    frame: Bounds<Pixels>,
    displays: &[Bounds<Pixels>],
    inset: Pixels,
) -> Bounds<Pixels> {
    let Some(width) = displays
        .iter()
        .map(|display| display.size.width)
        .reduce(Pixels::min)
    else {
        return frame;
    };
    let height = displays
        .iter()
        .map(|display| display.size.height)
        .reduce(Pixels::min)
        .unwrap_or(frame.size.height);
    let fitted = size(
        frame.size.width.min((width - inset * 2.).max(px(1.))),
        frame.size.height.min((height - inset * 2.).max(px(1.))),
    );
    let center = frame.center();
    Bounds {
        origin: point(center.x - fitted.width / 2., center.y - fitted.height / 2.),
        size: fitted,
    }
}

/// Every display's bounds in global points.
pub fn display_bounds(cx: &App) -> Vec<Bounds<Pixels>> {
    Display::list()
        .iter()
        .filter_map(|display| crate::app_windows::display_work_area(Some(display), cx))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    #[test]
    fn a_capture_remembers_the_display_it_was_taken_on() {
        let display: DisplayId = "1".parse().unwrap();
        let area = ScreenCaptureTarget::Area {
            screen: display.clone(),
            bounds: scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(10., 10.),
                scap_targets::bounds::LogicalSize::new(200., 100.),
            ),
        };
        assert_eq!(captured_display(&area), Some(display.clone()));
        let screen = ScreenCaptureTarget::Display {
            id: display.clone(),
        };
        assert_eq!(captured_display(&screen), Some(display));
        let window = ScreenCaptureTarget::Window {
            id: "0".parse().unwrap(),
        };
        assert_eq!(captured_display(&window), None);
    }

    #[test]
    fn each_capture_keeps_its_own_display() {
        let (one, two): (DisplayId, DisplayId) = ("0".parse().unwrap(), "1".parse().unwrap());
        let mut bundles = Vec::new();
        keep_bundle(&mut bundles, PathBuf::from("/shots/a.cap"), one.clone());
        keep_bundle(&mut bundles, PathBuf::from("/shots/b.cap"), two.clone());
        // A pin of the first capture, made after the second one.
        assert_eq!(
            bundle_display_id(&bundles, Path::new("/shots/a.cap/original.png")),
            Some(one)
        );
        assert_eq!(
            bundle_display_id(&bundles, Path::new("/shots/b.cap")),
            Some(two)
        );
        assert_eq!(
            bundle_display_id(&bundles, Path::new("/elsewhere/c.png")),
            None
        );
        for index in 0..(BUNDLES_KEPT + 8) {
            keep_bundle(
                &mut bundles,
                PathBuf::from(format!("/shots/{index}.cap")),
                "0".parse().unwrap(),
            );
        }
        assert_eq!(bundles.len(), BUNDLES_KEPT);
    }

    #[test]
    fn margins_are_measured_from_the_windows_own_display() {
        // A pin centred on a 1280x800 display right of a 1920x1080 one.
        let display = rect(1920., 0., 1280., 800.);
        let pin = rect(2360., 270., 400., 260.);
        assert_eq!(
            top_left_margin(pin, display),
            (px(270.), px(0.), px(0.), px(440.))
        );
    }

    #[test]
    fn a_band_sized_for_the_wide_display_fits_the_narrow_one() {
        let displays = [rect(0., 0., 1920., 1080.), rect(1920., 0., 1280., 800.)];
        let band = rect(40., 40., 1840., 240.);
        let fitted = fit_every_display(band, &displays, px(40.));
        assert_eq!(fitted.size, size(px(1200.), px(240.)));
        assert_eq!(fitted.center(), band.center());
    }

    #[test]
    fn fitting_leaves_a_frame_that_already_fits() {
        let displays = [rect(0., 0., 1920., 1080.)];
        let frame = rect(100., 100., 400., 300.);
        assert_eq!(fit_every_display(frame, &displays, px(40.)), frame);
        assert_eq!(fit_every_display(frame, &[], px(40.)), frame);
    }
}
