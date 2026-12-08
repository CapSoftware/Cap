//! The pointer on X11, read through XFIXES: the image the X server draws,
//! its hotspot, and where it is in root window pixels. X11 captures measure
//! in those same pixels, so a pixel is a point here.

use super::CursorShot;

/// Larger images are not cursors; the macOS reader refuses them too.
const MAX_SIDE: u16 = 1024;

pub fn snapshot() -> Option<CursorShot> {
    let image = crate::x11_query::cursor_image()?;
    shot_from_argb(
        (image.x, image.y),
        (image.width, image.height),
        (image.xhot, image.yhot),
        &image.cursor_image,
    )
}

/// XFIXES hands the image over as one premultiplied ARGB word a pixel, which
/// is what [`super::composite`] draws once the bytes are in RGBA order.
fn shot_from_argb(
    location: (i16, i16),
    size: (u16, u16),
    hotspot: (u16, u16),
    argb: &[u32],
) -> Option<CursorShot> {
    let (width, height) = size;
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    let argb = argb.get(..usize::from(width) * usize::from(height))?;
    let pixels = argb
        .iter()
        .flat_map(|pixel| {
            let [alpha, red, green, blue] = pixel.to_be_bytes();
            [red, green, blue, alpha]
        })
        .collect();
    Some(CursorShot {
        pixels: image::RgbaImage::from_raw(width.into(), height.into(), pixels)?,
        size: (width.into(), height.into()),
        hotspot: (hotspot.0.into(), hotspot.1.into()),
        location: (location.0.into(), location.1.into()),
        physical: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_words_become_rgba_pixels_at_the_hotspot() {
        // 2x1: opaque red, then half-covered white (premultiplied).
        let shot = shot_from_argb((300, 200), (2, 1), (1, 0), &[0xffff0000, 0x80808080]).unwrap();
        assert_eq!(shot.pixels.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(shot.pixels.get_pixel(1, 0).0, [128, 128, 128, 128]);
        assert_eq!(shot.size, (2., 1.));
        assert_eq!(shot.hotspot, (1., 0.));
        assert_eq!(shot.location, (300., 200.));
        assert!(shot.physical.is_none());
    }

    #[test]
    fn a_short_or_empty_image_is_no_cursor() {
        assert!(shot_from_argb((0, 0), (2, 2), (0, 0), &[0xff000000; 3]).is_none());
        assert!(shot_from_argb((0, 0), (0, 4), (0, 0), &[]).is_none());
        assert!(shot_from_argb((0, 0), (2048, 1), (0, 0), &[0; 2048]).is_none());
    }

    /// Against the X server the tests run on (xvfb in CI): the pointer comes
    /// back with an image, and the setting is offered. Skipped where there is
    /// no X11 session to ask.
    #[test]
    fn an_x11_session_hands_over_its_pointer() {
        if std::env::var_os("DISPLAY").is_none() || cap_recording::screenshot::uses_wayland_portal()
        {
            eprintln!("no X11 session: skipped");
            return;
        }
        assert!(super::super::super::cursor_supported());
        let shot = snapshot().expect("XFIXES gave no cursor");
        assert!(shot.pixels.width() > 0 && shot.pixels.height() > 0);
        assert!(shot.pixels.pixels().any(|pixel| pixel[3] > 0));
        assert!(shot.hotspot.0 < shot.size.0 && shot.hotspot.1 < shot.size.1);
    }

    #[test]
    fn the_pointer_lands_where_the_x_server_has_it() {
        // A 2x2 opaque white pointer, hotspot at its top-left, at root
        // (101, 51): on a display at (100, 50) it covers pixels (1..3, 1..3).
        let shot = shot_from_argb((101, 51), (2, 2), (0, 0), &[0xffffffff; 4]).unwrap();
        let capture = image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 4));
        let drawn = super::super::composite(capture, &shot, (100., 50.), 1.).into_rgb8();
        assert_eq!(drawn.get_pixel(1, 1).0, [255, 255, 255]);
        assert_eq!(drawn.get_pixel(2, 2).0, [255, 255, 255]);
        assert_eq!(drawn.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(drawn.get_pixel(3, 3).0, [0, 0, 0]);
    }
}
