//! Linux: the pin draws its own shadow. Its window is bigger than the image
//! by [`MARGIN`] on every side, the image sits in the middle at the place a
//! window of its own size would have, and the shadow falls into the margin.
//! Only the image takes the pointer. The margin stays when Shadow is off, so
//! turning it on or off never moves the image.
//!
//! On X11 with no compositing manager nothing behind a window shows through
//! its transparent parts: pins keep a window the size of the image there and
//! offer no Shadow.

use std::sync::OnceLock;

use gpui::{Bounds, BoxShadow, Pixels, Size, Window, hsla, point, px, size};

/// Room around the image for the shadow: it is under 1 % black where the
/// margin ends, two blur radii past the image's lower edge.
pub const MARGIN: f32 = 16.;
/// The macOS pin's shadow (`mac.rs`): 34 % black, a 7 pt blur, 2 pt down.
pub const OPACITY: f32 = 0.34;
pub const BLUR: f32 = 7.;
pub const OFFSET_Y: f32 = 2.;

/// The margin pins get in this session, decided once: none on X11 without a
/// compositing manager.
pub fn margin() -> f32 {
    static MARGIN_HERE: OnceLock<f32> = OnceLock::new();
    *MARGIN_HERE.get_or_init(|| {
        let see_through = cap_recording::screenshot::uses_wayland_portal()
            || crate::x11_query::compositing();
        if !see_through {
            tracing::info!("pins draw no shadow: no compositing manager runs on this X screen");
        }
        margin_for(see_through)
    })
}

/// Whether pins draw a shadow here (and offer the Shadow option).
pub fn active() -> bool {
    margin() > 0.
}

pub fn margin_for(see_through: bool) -> f32 {
    if see_through { MARGIN } else { 0. }
}

/// The window around an image at `image`.
pub fn outset(image: Bounds<Pixels>, margin: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(image.origin.x - px(margin), image.origin.y - px(margin)),
        size: size(
            image.size.width + px(2. * margin),
            image.size.height + px(2. * margin),
        ),
    }
}

/// The image inside a window at `window`.
pub fn inset(window: Bounds<Pixels>, margin: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(window.origin.x + px(margin), window.origin.y + px(margin)),
        size: image_size(window.size, margin),
    }
}

/// The image's size inside a window of `window` size.
pub fn image_size(window: Size<Pixels>, margin: f32) -> Size<Pixels> {
    size(
        (window.width - px(2. * margin)).max(px(0.)),
        (window.height - px(2. * margin)).max(px(0.)),
    )
}

/// The image of `image` size in its window's own points.
pub fn image_rect(image: Size<Pixels>, margin: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(margin), px(margin)),
        size: image,
    }
}

/// The shadow under an image with corners of `radius`.
pub fn shadow() -> BoxShadow {
    BoxShadow::new(px(0.), px(OFFSET_Y), hsla(0., 0., 0., OPACITY)).blur_radius(px(BLUR))
}

/// X11: the window takes the pointer on `rect` (its own points) only, through
/// its input shape. False where it is not an X11 window or the X server
/// refused.
pub fn set_x11_input(window: &Window, rect: Bounds<Pixels>) -> bool {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::{ClipOrdering, Rectangle};

    let Some(window_id) = crate::platform::x11_window_id(window) else {
        return false;
    };
    let device = device_rect(rect, window.scale_factor());
    let shaped = || -> anyhow::Result<()> {
        let (connection, _) = x11rb::connect(None)?;
        connection
            .shape_rectangles(
                SO::SET,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                window_id,
                0,
                0,
                &[Rectangle {
                    x: device.0,
                    y: device.1,
                    width: device.2,
                    height: device.3,
                }],
            )?
            .check()?;
        connection.flush()?;
        Ok(())
    };
    shaped()
        .inspect_err(|error| tracing::debug!(%error, "pin input shape not set"))
        .is_ok()
}

/// `rect` in device pixels for an X request.
pub fn device_rect(rect: Bounds<Pixels>, scale: f32) -> (i16, i16, u16, u16) {
    let to = |value: Pixels| (f32::from(value) * scale).round();
    (
        to(rect.origin.x) as i16,
        to(rect.origin.y) as i16,
        to(rect.size.width).max(1.) as u16,
        to(rect.size.height).max(1.) as u16,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }
    }

    #[test]
    fn the_image_stays_where_a_window_of_its_own_size_would_be() {
        let image = rect(300., 200., 640., 400.);
        let window = outset(image, MARGIN);
        assert_eq!(window, rect(284., 184., 672., 432.));
        assert_eq!(inset(window, MARGIN), image);
        assert_eq!(image_rect(image.size, MARGIN), rect(16., 16., 640., 400.));
        // Without a margin the window is the image, as before.
        assert_eq!(outset(image, 0.), image);
        assert_eq!(inset(image, 0.), image);
    }

    #[test]
    fn x11_without_a_compositing_manager_gets_no_margin() {
        assert_eq!(margin_for(true), MARGIN);
        assert_eq!(margin_for(false), 0.);
    }

    #[test]
    fn a_window_smaller_than_its_margin_holds_an_empty_image() {
        assert_eq!(image_size(size(px(20.), px(40.)), MARGIN), size(px(0.), px(8.)));
    }

    #[test]
    fn the_shadow_matches_the_macos_pin() {
        let shadow = shadow();
        assert_eq!(shadow.offset, point(px(0.), px(2.)));
        assert_eq!(shadow.blur_radius, px(7.));
        assert_eq!(shadow.spread_radius, px(0.));
        assert!(!shadow.inset);
        assert!((shadow.color.a - 0.34).abs() < 1e-6);
        assert_eq!(shadow.color.l, 0.);
    }

    /// gpui's blur is a gaussian with the blur radius as its sigma. Where the
    /// window ends below the image (the side the shadow falls to) it is under
    /// 1 % black.
    #[test]
    fn the_margin_holds_the_visible_shadow() {
        let below = MARGIN - OFFSET_Y;
        let sigma = BLUR;
        // Tail of a gaussian past `below`, for a long straight edge.
        let tail = 0.5 * erfc(below / (sigma * std::f32::consts::SQRT_2));
        assert!(OPACITY * tail < 0.01, "{}", OPACITY * tail);
    }

    fn erfc(x: f32) -> f32 {
        // Abramowitz and Stegun 7.1.26, plenty for a bound.
        let t = 1. / (1. + 0.327_591_1 * x);
        let poly = t
            * (0.254_829_6
                + t * (-0.284_496_74 + t * (1.421_413_7 + t * (-1.453_152_1 + t * 1.061_405_4))));
        poly * (-x * x).exp()
    }

    #[test]
    fn input_shapes_are_in_device_pixels() {
        assert_eq!(device_rect(rect(16., 16., 640., 400.), 1.), (16, 16, 640, 400));
        assert_eq!(device_rect(rect(16., 16., 640., 400.), 2.), (32, 32, 1280, 800));
        assert_eq!(device_rect(rect(16., 16., 0., 0.), 1.5), (24, 24, 1, 1));
    }
}
