//! The pointer drawn into a full-display or self-timer screenshot. The
//! capture backends leave it out, so its image is read from the system as
//! the capture starts and drawn where it was.

/// The pointer as it was when a capture started.
pub struct CursorShot {
    /// Premultiplied RGBA at the image's own pixel size.
    pub pixels: image::RgbaImage,
    /// Its size on screen, in points.
    pub size: (f64, f64),
    /// The hotspot from its top-left, in points.
    pub hotspot: (f64, f64),
    /// The hotspot's position, in global points.
    pub location: (f64, f64),
    /// The hotspot in physical screen pixels, where global points are not
    /// one space (Windows with displays at different scales).
    pub physical: Option<(i32, i32)>,
}

/// Draw `shot` onto `image`, a capture whose top-left sits at `origin`
/// (global points) with `scale` pixels per point.
pub fn composite(
    image: image::DynamicImage,
    shot: &CursorShot,
    origin: (f64, f64),
    scale: f64,
) -> image::DynamicImage {
    let width = (shot.size.0 * scale).round().max(1.) as u32;
    let height = (shot.size.1 * scale).round().max(1.) as u32;
    if shot.pixels.width() == 0 || shot.pixels.height() == 0 || !scale.is_finite() {
        return image;
    }
    let resized;
    let cursor = if (width, height) == shot.pixels.dimensions() {
        &shot.pixels
    } else {
        resized = image::imageops::resize(
            &shot.pixels,
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
        &resized
    };
    let left = ((shot.location.0 - shot.hotspot.0 - origin.0) * scale).round() as i64;
    let top = ((shot.location.1 - shot.hotspot.1 - origin.1) * scale).round() as i64;
    match image {
        image::DynamicImage::ImageRgb8(mut rgb) => {
            blend(cursor, (left, top), rgb.dimensions(), |x, y, src| {
                let dst = rgb.get_pixel_mut(x, y);
                for channel in 0..3 {
                    dst[channel] = over(src[channel], src[3], dst[channel]);
                }
            });
            image::DynamicImage::ImageRgb8(rgb)
        }
        other => {
            let mut rgba = other.into_rgba8();
            blend(cursor, (left, top), rgba.dimensions(), |x, y, src| {
                let dst = rgba.get_pixel_mut(x, y);
                for channel in 0..3 {
                    dst[channel] = over(src[channel], src[3], dst[channel]);
                }
                dst[3] = over(src[3], src[3], dst[3]);
            });
            image::DynamicImage::ImageRgba8(rgba)
        }
    }
}

/// Premultiplied source over destination, one channel.
fn over(source: u8, alpha: u8, destination: u8) -> u8 {
    let kept = destination as u32 * (255 - alpha as u32) / 255;
    (source as u32 + kept).min(255) as u8
}

fn blend(
    cursor: &image::RgbaImage,
    at: (i64, i64),
    bounds: (u32, u32),
    mut put: impl FnMut(u32, u32, &image::Rgba<u8>),
) {
    let clipped = |origin: i64, limit: u32, size: u32| {
        let source = origin.saturating_neg().clamp(0, i64::from(size)) as u32;
        let target = origin.clamp(0, i64::from(limit)) as u32;
        (target, source, (size - source).min(limit - target))
    };
    let (tx, sx, width) = clipped(at.0, bounds.0, cursor.width());
    let (ty, sy, height) = clipped(at.1, bounds.1, cursor.height());
    for (y, row) in cursor
        .rows()
        .skip(sy as usize)
        .take(height as usize)
        .enumerate()
    {
        for (x, pixel) in row.skip(sx as usize).take(width as usize).enumerate() {
            if pixel[3] != 0 {
                put(tx + x as u32, ty + y as u32, pixel);
            }
        }
    }
}

/// The pointer as it is now. Main thread only.
#[cfg(target_os = "macos")]
pub fn snapshot() -> Option<CursorShot> {
    mac::snapshot()
}

#[cfg(windows)]
pub fn snapshot() -> Option<CursorShot> {
    windows::snapshot()
}

#[cfg(target_os = "linux")]
pub fn snapshot() -> Option<CursorShot> {
    x11::snapshot()
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn snapshot() -> Option<CursorShot> {
    None
}

#[cfg(windows)]
#[path = "cursor_windows.rs"]
mod windows;

#[cfg(target_os = "linux")]
#[path = "cursor_x11.rs"]
mod x11;

/// Whether the pointer in `shot` is on the display `target` captures. Each
/// Windows display's points are its own pixels over its own scale, so points
/// from two displays at different scales can coincide; a pointer on another
/// display is left out rather than drawn where its points happen to land.
pub fn on_target(
    shot: &CursorShot,
    target: &cap_recording::sources::screen_capture::ScreenCaptureTarget,
) -> bool {
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;
    let Some((x, y)) = shot.physical else {
        return true;
    };
    let screen = match target {
        ScreenCaptureTarget::Display { id } => id,
        ScreenCaptureTarget::Area { screen, .. } => screen,
        _ => return true,
    };
    #[cfg(windows)]
    {
        let Some(bounds) = scap_targets::Display::from_id(screen)
            .and_then(|display| display.raw_handle().physical_bounds())
        else {
            return true;
        };
        let (left, top) = (bounds.position().x(), bounds.position().y());
        let (width, height) = (bounds.size().width(), bounds.size().height());
        let (x, y) = (f64::from(x), f64::from(y));
        x >= left && y >= top && x < left + width && y < top + height
    }
    #[cfg(not(windows))]
    {
        let _ = (screen, x, y);
        true
    }
}

/// Where a capture of `target` sits on screen, in global points, and its
/// width in points, so its pixels-per-point can be worked out.
pub fn target_frame(
    target: &cap_recording::sources::screen_capture::ScreenCaptureTarget,
) -> Option<((f64, f64), f64)> {
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;
    let (screen, area) = match target {
        ScreenCaptureTarget::Display { id } => (id, None),
        ScreenCaptureTarget::Area { screen, bounds } => (screen, Some(bounds)),
        _ => return None,
    };
    let display = scap_targets::Display::from_id(screen)?;
    let bounds = display.raw_handle().logical_bounds()?;
    let origin = (bounds.position().x(), bounds.position().y());
    Some(match area {
        Some(area) => (
            (
                origin.0 + area.position().x(),
                origin.1 + area.position().y(),
            ),
            area.size().width(),
        ),
        None => (origin, bounds.size().width()),
    })
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use objc2::{msg_send, sel};

    use super::CursorShot;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGImageGetWidth(image: *const c_void) -> usize;
        fn CGImageGetHeight(image: *const c_void) -> usize;
        fn CGColorSpaceCreateDeviceRGB() -> *const c_void;
        fn CGColorSpaceRelease(space: *const c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *const c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(context: *mut c_void, rect: CGRect, image: *const c_void);
        fn CGContextRelease(context: *mut c_void);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    /// `kCGImageAlphaPremultipliedLast`, bytes in RGBA order.
    const PREMULTIPLIED_RGBA: u32 = 1;

    pub fn snapshot() -> Option<CursorShot> {
        let location = super::super::pointer_location()?;
        let class = AnyClass::get(c"NSCursor")?;
        unsafe {
            let mut cursor: *mut AnyObject = msg_send![class, currentSystemCursor];
            if cursor.is_null() {
                cursor = msg_send![class, currentCursor];
            }
            if cursor.is_null() {
                return None;
            }
            let image: *mut AnyObject = msg_send![cursor, image];
            if image.is_null() {
                return None;
            }
            let size: objc2_foundation::NSSize = msg_send![image, size];
            let hotspot: objc2_foundation::NSPoint = msg_send![cursor, hotSpot];
            if !(size.width.is_finite() && size.height.is_finite())
                || size.width <= 0.
                || size.height <= 0.
            {
                return None;
            }
            // `CGImageForProposedRect:context:hints:` hands back a CGImageRef,
            // which `msg_send!`'s encoding check would refuse as an object.
            let send: unsafe extern "C" fn(
                *mut AnyObject,
                Sel,
                *const c_void,
                *mut AnyObject,
                *mut AnyObject,
            ) -> *const c_void = std::mem::transmute(objc2::ffi::objc_msgSend as *const ());
            let cg_image = send(
                image,
                sel!(CGImageForProposedRect:context:hints:),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if cg_image.is_null() {
                return None;
            }
            let (width, height) = (CGImageGetWidth(cg_image), CGImageGetHeight(cg_image));
            if width == 0 || height == 0 || width > 1024 || height > 1024 {
                return None;
            }
            let mut pixels = vec![0u8; width * height * 4];
            let space = CGColorSpaceCreateDeviceRGB();
            let context = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                space,
                PREMULTIPLIED_RGBA,
            );
            CGColorSpaceRelease(space);
            if context.is_null() {
                return None;
            }
            CGContextDrawImage(
                context,
                CGRect {
                    x: 0.,
                    y: 0.,
                    width: width as f64,
                    height: height as f64,
                },
                cg_image,
            );
            CGContextRelease(context);
            Some(CursorShot {
                pixels: image::RgbaImage::from_raw(width as u32, height as u32, pixels)?,
                size: (size.width, size.height),
                hotspot: (hotspot.x, hotspot.y),
                location,
                physical: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pointer() -> CursorShot {
        CursorShot {
            pixels: image::RgbaImage::from_fn(64, 64, |x, y| {
                if x <= y / 2 {
                    image::Rgba([90, 40, 5, 128])
                } else {
                    image::Rgba([0; 4])
                }
            }),
            size: (64., 64.),
            hotspot: (0., 0.),
            location: (0., 0.),
            physical: None,
        }
    }
    #[test]
    fn clipping_the_cursor_keeps_the_correct_source_coordinates() {
        let src = image::RgbaImage::from_fn(7, 5, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        for at in [(-1, -2), (2, 1), (-8, 1), (3, 4), (0, 0)] {
            let mut actual = Vec::new();
            blend(&src, at, (3, 4), |x, y, p| actual.push((x, y, *p)));
            let expected: Vec<_> = src
                .enumerate_pixels()
                .filter_map(|(x, y, p)| {
                    let x = i64::from(x) + at.0;
                    let y = i64::from(y) + at.1;
                    ((0..3).contains(&x) && (0..4).contains(&y)).then_some((x as u32, y as u32, *p))
                })
                .collect();
            assert_eq!(actual, expected);
        }
    }
    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_cursor_blend() {
        let shot = pointer();
        let base = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            128,
            128,
            image::Rgb([10, 10, 10]),
        ));
        let expected = composite(base.clone(), &shot, (0., 0.), 1.);
        let mut samples = [0; 101];
        for sample in &mut samples {
            let input = base.clone();
            let start = std::time::Instant::now();
            let result = std::hint::black_box(composite(input, &shot, (0., 0.), 1.));
            *sample = start.elapsed().as_nanos();
            assert!(result == expected);
        }
        samples.sort_unstable();
        eprintln!("cursor_blend {} ns", samples[50]);
    }
}
