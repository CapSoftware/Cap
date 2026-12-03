//! Letting the pointer through a window on Linux: an empty X11 input shape
//! (`platform::set_x11_click_through`), or on Wayland an empty input region
//! on the window's surface. What the window draws is unchanged either way.

use gpui::Window;

/// Lets the pointer through `window`, or gives it back its input. False where
/// the window takes the pointer as before.
pub fn set_click_through(window: &mut Window, click_through: bool) -> bool {
    if crate::platform::set_x11_click_through(window, click_through) {
        return true;
    }
    if window.wayland_surface().is_none() {
        tracing::info!("click-through: the window has neither an X11 window nor a Wayland surface");
        return false;
    }
    // gpui commits the region at once, so the very next click goes through.
    // One pixel in the corner rather than none: an empty region is not read
    // as "no input" everywhere.
    let corner = [gpui::Bounds {
        origin: gpui::point(gpui::px(0.), gpui::px(0.)),
        size: gpui::size(gpui::px(1.), gpui::px(1.)),
    }];
    window.set_input_region(click_through.then_some(&corner[..]));
    tracing::info!(click_through, "click-through set on the Wayland surface");
    true
}
